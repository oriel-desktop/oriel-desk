//! How messages go over a stream: each is its length, four bytes with the
//! most significant first, and then that many bytes.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The most one message may be. Files come in chunks far smaller than
/// this, so anything longer is someone trying to make us allocate.
pub const MAX: usize = 5 * 1024 * 1024;

/// Reads one message; `None` when the stream ends between messages.
pub async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match stream.read_exact(&mut length).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a message of {length} bytes is too long"),
        ));
    }
    let mut message = vec![0; length];
    stream.read_exact(&mut message).await?;
    Ok(Some(message))
}

/// Writes one message.
pub async fn write(stream: &mut (impl AsyncWrite + Unpin), message: &[u8]) -> io::Result<()> {
    let length = u32::try_from(message.len())
        .ok()
        .filter(|&length| length as usize <= MAX)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "message too long"))?;
    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(message).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn goes_there_and_back() {
        let (mut near, mut far) = tokio::io::duplex(64);
        write(&mut near, b"hello").await.unwrap();
        drop(near);
        assert_eq!(read(&mut far).await.unwrap().unwrap(), b"hello");
        assert_eq!(read(&mut far).await.unwrap(), None);
    }

    #[tokio::test]
    async fn refuses_what_is_too_long_before_reading_it() {
        let (mut near, mut far) = tokio::io::duplex(64);
        near.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(read(&mut far).await.is_err());
    }

    #[tokio::test]
    async fn a_message_cut_short_is_an_error() {
        let (mut near, mut far) = tokio::io::duplex(64);
        near.write_all(&[0, 0, 0, 9, 1]).await.unwrap();
        drop(near);
        assert!(read(&mut far).await.is_err());
    }
}
