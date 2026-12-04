//! oriel-share, followed over its socket as oriel-desk follows it
//! (`crate::link`): its `status`, the devices it finds, and what it says
//! of the transfers going out. Devices are looked for while the window is
//! open: `discover` is said whenever the service says it is not looking,
//! which it stops doing by itself after five minutes, or when another
//! window that asked has closed.
//!
//! Sending is the one request whose answer matters, the transfer's
//! number, by which the window knows which of the transfers it hears of
//! are its own; it is asked on a connection of its own, off the UI thread,
//! so that the link stays as oriel-desk has it.

use std::path::PathBuf;
use std::time::Duration;

use oriel_ipc::client::Client;
use oriel_ui::*;
use serde_json::{Value, json};

use crate::lang::tr;
use crate::link::{Link, Said};

/// How long the service has to answer.
const ANSWER: Duration = Duration::from_secs(5);

/// What is sent: files and folders, or text (a link is text too).
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Files(Vec<PathBuf>),
    Text(String),
}

/// One device something was sent to from this window.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    /// The device as it was when chosen, so that it stays in the list
    /// after it stops being seen, as a phone does once it takes something.
    pub device: Value,
    /// The transfer's number, once the service has answered.
    pub transfer: Option<u64>,
    /// Why it was not sent at all.
    pub refused: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Share {
    /// Its `status`, while it is there.
    pub status: Signal<Option<Value>>,
    /// What it has found, in the order found.
    pub devices: Signal<Vec<Value>>,
    /// Every transfer going out it has told of, as it last told it.
    pub transfers: Signal<Vec<Value>>,
    /// What was sent from here, the latest last.
    pub sent: Signal<Vec<Sent>>,
}

/// The socket oriel-share listens on.
fn socket() -> Option<PathBuf> {
    oriel_ipc::socket_path("share", "ORIEL_SHARE_SOCKET")
}

/// Puts what was told in a list in place of what had its `id`, or last.
fn put(list: &mut Vec<Value>, e: Value) {
    match list.iter_mut().find(|x| x["id"] == e["id"]) {
        Some(old) => *old = e,
        None => list.push(e),
    }
}

/// Whether a transfer is over.
pub fn over(t: &Value) -> bool {
    matches!(
        t["state"].as_str(),
        Some("done" | "rejected" | "cancelled" | "failed")
    )
}

impl Share {
    /// Starts following the service, and looking for devices once it is
    /// there.
    pub fn start() -> Share {
        let status = signal(None::<Value>);
        let devices = signal(Vec::<Value>::new());
        let transfers = signal(Vec::<Value>::new());
        let sent = signal(Vec::<Sent>::new());
        let share = Share {
            status,
            devices,
            transfers,
            sent,
        };
        let link = Link::open(
            "oriel-share",
            socket,
            vec![json!({"do": "subscribe"})],
            move |said| match said {
                Said::Up => {}
                Said::Down => {
                    status.set(None);
                    devices.set(Vec::new());
                    // What was going out went with the service.
                    let lost = transfers.with_untracked(|t| {
                        t.iter()
                            .filter(|t| !over(t))
                            .filter_map(|t| t["id"].as_u64())
                            .collect::<Vec<_>>()
                    });
                    sent.update(|s| {
                        for x in s
                            .iter_mut()
                            .filter(|x| x.transfer.is_some_and(|t| lost.contains(&t)))
                        {
                            x.refused = Some(tr!("Nearby Share stopped").to_owned());
                        }
                    });
                    transfers.set(Vec::new());
                }
                Said::Event(e) => match e["event"].as_str() {
                    Some("status") => status.set(Some(e)),
                    Some("device") => devices.update(|d| put(d, e)),
                    Some("device-gone") => devices.update(|d| d.retain(|x| x["id"] != e["id"])),
                    Some("transfer") if e["direction"] == "out" => transfers.update(|t| put(t, e)),
                    _ => {}
                },
            },
        );
        effect(move || {
            let idle = status.with(|s| s.as_ref().is_some_and(|s| s["discovering"] == false));
            if idle {
                link.tell(json!({"do": "discover", "on": true}));
            }
        });
        share
    }

    /// Sends `what` to `device`, in place of whatever was sent to it
    /// before.
    pub fn send(self, device: Value, what: &What) {
        let id = device["id"].clone();
        let mut request = json!({"do": "send", "device": id});
        match what {
            What::Files(files) => request["files"] = json!(files),
            What::Text(text) => request["text"] = json!(text),
        }
        self.sent.update(|s| {
            s.retain(|x| x.device["id"] != id);
            s.push(Sent {
                device,
                transfer: None,
                refused: None,
            });
        });
        let sent = self.sent;
        background(
            move || ask(request),
            move |answer| {
                sent.update(|s| {
                    // Not if it was sent to again meanwhile.
                    let Some(x) = s.iter_mut().find(|x| {
                        x.device["id"] == id && x.transfer.is_none() && x.refused.is_none()
                    }) else {
                        return;
                    };
                    match answer {
                        Ok(n) => x.transfer = n.as_u64(),
                        Err(why) => x.refused = Some(why),
                    }
                })
            },
        );
    }

    /// Gives up a transfer going out.
    pub fn cancel(self, transfer: u64) {
        background(
            move || ask(json!({"do": "cancel", "transfer": transfer})),
            |answer| {
                if let Err(why) = answer {
                    log::warn!("cannot cancel: {why}");
                }
            },
        );
    }

    /// The transfer, as last told, of what was sent to the device `id`.
    pub fn transfer_to(self, id: &Value) -> Option<(Sent, Option<Value>)> {
        let sent = self
            .sent
            .with(|s| s.iter().find(|x| x.device["id"] == *id).cloned())?;
        let told = sent.transfer.and_then(|n| {
            self.transfers
                .with(|t| t.iter().find(|t| t["id"] == n).cloned())
        });
        Some((sent, told))
    }

    /// The devices to show: those seen, then those sent to that are no
    /// longer seen.
    pub fn shown(self) -> Vec<Value> {
        let mut all = self.devices.get();
        self.sent.with(|s| {
            for x in s {
                if !all.iter().any(|d| d["id"] == x.device["id"]) {
                    all.push(x.device.clone());
                }
            }
        });
        all
    }
}

/// Asks the service once, on a connection of its own; blocks, so it is
/// for another thread, or for the end.
pub fn ask(request: Value) -> Result<Value, String> {
    let path = socket().ok_or_else(|| tr!("Nearby Share is not running").to_owned())?;
    let mut client =
        Client::connect(&path).map_err(|_| tr!("Nearby Share is not running").to_owned())?;
    match client.call(request, ANSWER) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(refusal)) => Err(refusal.message),
        Err(e) => Err(e.to_string()),
    }
}
