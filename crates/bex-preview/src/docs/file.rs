//! A document's bytes as `Read + Seek`, for readers that live longer than the request that opened them.

use std::{
    io::{self, BufReader, Read, Seek, SeekFrom},
    sync::Arc,
};

use parking_lot::Mutex;

use crate::api::{ByteSource, Cancel, Fail};

/// Buffered, because zip and XML readers ask for a few bytes at a time.
pub type File = BufReader<Bytes>;

/// Reads from a [`ByteSource`] until its request is cancelled.
///
/// Cancelling is an error of kind `Other` here. `Interrupted` says "try again", and that is what `read_exact`,
/// `read_to_end` and XML readers do, for ever.
pub struct Bytes {
    source: Arc<dyn ByteSource>,
    position: u64,
    switch: Switch,
}

/// Which request the reading is for.
#[derive(Clone)]
pub struct Switch(Arc<Mutex<Cancel>>);

impl Switch {
    pub fn set(&self, cancel: &Cancel) {
        *self.0.lock() = cancel.clone();
    }
}

pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> (File, Switch) {
    let switch = Switch(Arc::new(Mutex::new(cancel.clone())));
    let bytes = Bytes {
        source,
        position: 0,
        switch: switch.clone(),
    };
    (BufReader::with_capacity(32 << 10, bytes), switch)
}

/// What an attempt came to. Readers have many errors for being cancelled in the middle; they are all the same to us.
pub fn settled<T>(result: Result<T, Fail>, cancel: &Cancel) -> Result<T, Fail> {
    match result {
        Err(_) if cancel.is_cancelled() => Err(Fail::Cancelled),
        result => result,
    }
}

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let cancel = self.switch.0.lock().clone();
        let n = match self.source.read_at(self.position, buf, &cancel) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return Err(io::Error::other("cancelled"));
            }
            result => result?,
        };
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Bytes {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match to {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.source.len(), delta),
        };
        let position = base.checked_add_signed(delta);
        self.position = position.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;

    #[test]
    fn cancelling_ends_reading() {
        let cancel = Cancel::new();
        let (mut file, switch) = open(Arc::new(MemSource::new(*b"0123456789")), &cancel);
        file.seek(SeekFrom::End(-4)).unwrap();
        let mut rest = String::new();
        file.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "6789");
        cancel.cancel();
        file.seek(SeekFrom::Start(0)).unwrap();
        // With `Interrupted` this would not come back.
        assert!(file.read_to_end(&mut Vec::new()).is_err());
        switch.set(&Cancel::new());
        assert_eq!(file.read_to_end(&mut Vec::new()).unwrap(), 10);
    }
}
