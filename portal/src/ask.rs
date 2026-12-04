//! Questions to the user. The daemon cannot ask anyone itself: it has a
//! program of the desktop's, `oriel-portal-ask` (beside the daemon, or
//! what `ORIEL_PORTAL_ASK` names), show each question, and takes the
//! answer it gives. The program is given the question on its input, one
//! line of JSON (what kind of question it is, and what that kind needs),
//! and says the user's answer on its output, one line of JSON (`allow`,
//! and for some kinds `choice`), then ends; one that ends without saying
//! anything is taken as no. So only what the daemon started can answer,
//! and nothing that can connect to its socket.
//!
//! One question is shown at a time; those asked meanwhile wait their
//! turn, in the order asked. A question whose owner no longer wants the
//! answer is withdrawn: one waiting is forgotten, and the one shown has
//! its program's input closed, which ends it. There is no time limit: a
//! question is open until it is answered or its owner gives it up, as the
//! program asking is there to be seen.
//!
//! What a question is about is the part's that asked it: here it is only
//! known by whose it is ([`Owner`]), for the answer to go back there.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use zbus::zvariant::OwnedObjectPath;

/// Whose a question is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// A picture offered as wallpaper, by the portal's request.
    Wallpaper(OwnedObjectPath),
    /// Which screens to show a program, by the portal's request.
    ScreenCast(OwnedObjectPath),
    /// Where on the screen a picture or a colour is taken for a program,
    /// by the portal's request.
    Screenshot(OwnedObjectPath),
}

/// What the user said to a question.
pub struct Answer {
    pub owner: Owner,
    pub allow: bool,
    /// What was chosen, where there was a choice.
    pub choice: Option<Value>,
}

/// A question waiting its turn.
struct Waiting {
    number: u64,
    about: Value,
    owner: Owner,
}

/// The question being shown, and the program that shows it.
struct Shown {
    number: u64,
    owner: Owner,
    lines: Lines<BufReader<ChildStdout>>,
    /// Closed to withdraw it, which ends the program.
    _input: std::io::PipeWriter,
    /// Not waited for: once its input is closed it ends by itself.
    _process: Child,
}

pub struct Questions {
    program: PathBuf,
    last: u64,
    shown: Option<Shown>,
    waiting: VecDeque<Waiting>,
}

impl Default for Questions {
    fn default() -> Self {
        Self::new(program())
    }
}

/// Where `oriel-portal-ask` is: `ORIEL_PORTAL_ASK`, or beside the daemon.
fn program() -> PathBuf {
    if let Some(path) = std::env::var_os("ORIEL_PORTAL_ASK") {
        return path.into();
    }
    let beside = std::env::current_exe().ok();
    let beside = beside.as_deref().and_then(|daemon| daemon.parent());
    beside.map_or_else(
        || "oriel-portal-ask".into(),
        |dir| dir.join("oriel-portal-ask"),
    )
}

impl Questions {
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            last: 0,
            shown: None,
            waiting: VecDeque::new(),
        }
    }

    /// Asks the user what `about` says, an object with a `kind` and what
    /// that kind of question needs: its number, or nothing when there is
    /// no program to ask with.
    pub fn ask(&mut self, about: Value, owner: Owner) -> Option<u64> {
        if !self.program.is_file() {
            eprintln!("{} is not there to ask the user", self.program.display());
            return None;
        }
        self.last += 1;
        let waiting = Waiting {
            number: self.last,
            about,
            owner,
        };
        if self.shown.is_some() {
            self.waiting.push_back(waiting);
            return Some(self.last);
        }
        let number = self.last;
        match self.show(waiting) {
            Ok(()) => Some(number),
            Err(err) => {
                eprintln!("{}: {err}", self.program.display());
                None
            }
        }
    }

    /// Withdraws a question whose owner no longer wants the answer.
    pub fn withdraw(&mut self, question: u64) {
        if self.shown.as_ref().is_some_and(|shown| shown.number == question) {
            self.shown = None;
        } else {
            self.waiting.retain(|waiting| waiting.number != question);
        }
    }

    /// The line the program showing a question says next, or that it
    /// ended; never, while none is shown. It may be given up at any point
    /// without losing anything.
    pub async fn heard(&mut self) -> Option<String> {
        match &mut self.shown {
            Some(shown) => shown.lines.next_line().await.ok().flatten(),
            None => std::future::pending().await,
        }
    }

    /// Closes the question shown with what its program said, `None` once
    /// it ended without a word; and shows the next. The answer goes to
    /// whose question it was: one that is not an answer is a no.
    pub fn answered(&mut self, said: Option<String>) -> Vec<Answer> {
        let mut answers = Vec::new();
        if let Some(shown) = self.shown.take() {
            let answer = said.as_deref().and_then(|line| {
                let answer: Value = serde_json::from_str(line).ok()?;
                let allow = answer.get("allow")?.as_bool()?;
                Some((allow, answer.get("choice").filter(|c| !c.is_null()).cloned()))
            });
            if said.is_some() && answer.is_none() {
                eprintln!("{} said what is not an answer", self.program.display());
            }
            let (allow, choice) = answer.unwrap_or((false, None));
            answers.push(Answer {
                owner: shown.owner,
                allow,
                choice,
            });
        }
        // The next that can be shown; those whose program does not start
        // are answered no, as the user was never asked.
        while self.shown.is_none()
            && let Some(waiting) = self.waiting.pop_front()
        {
            let owner = waiting.owner.clone();
            if let Err(err) = self.show(waiting) {
                eprintln!("{}: {err}", self.program.display());
                answers.push(Answer {
                    owner,
                    allow: false,
                    choice: None,
                });
            }
        }
        answers
    }

    /// Starts the program that shows a question, and hands it the
    /// question.
    fn show(&mut self, waiting: Waiting) -> std::io::Result<()> {
        let (read, mut input) = std::io::pipe()?;
        let mut process = Command::new(&self.program)
            .stdin(Stdio::from(read))
            .stdout(Stdio::piped())
            .spawn()?;
        let lines = BufReader::new(process.stdout.take().expect("it was piped")).lines();
        // One line, read by the program first of all: far less than a
        // pipe holds, so this does not wait on it.
        writeln!(input, "{}", waiting.about)?;
        self.shown = Some(Shown {
            number: waiting.number,
            owner: waiting.owner,
            lines,
            _input: input,
            _process: process,
        });
        Ok(())
    }
}
