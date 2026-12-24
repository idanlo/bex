//! A [`ByteSource`] as an `IStream`, so that Windows' decoders can read from anywhere.

use std::{
    ffi::c_void,
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
};

use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            E_ABORT, E_NOTIMPL, S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION,
            STG_E_INVALIDPOINTER, STG_E_READFAULT,
        },
        System::Com::{
            ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC,
            STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
        },
    },
    core::{HRESULT, Ref, Result, implement},
};

use crate::{
    api::{ByteSource, Cancel, Fail},
    source::WindowReader,
};

/// What went wrong while a decoder was reading. The decoder only says that something did.
#[derive(Clone, Default)]
pub struct ReadError(Arc<Mutex<Option<io::Error>>>);

impl ReadError {
    /// The error, once.
    pub fn take(&self) -> Option<Fail> {
        self.0.lock().take().map(Fail::from)
    }
}

/// A read-only stream over a source. Reads end with `E_ABORT` once `cancel` is set, which ends the decoding too.
pub fn over(source: Arc<dyn ByteSource>, cancel: Cancel) -> (IStream, ReadError) {
    let error = ReadError::default();
    let stream = SourceStream {
        reader: Mutex::new(WindowReader::new(source.clone(), cancel.clone())),
        source,
        cancel,
        error: error.clone(),
    };
    (stream.into(), error)
}

#[implement(IStream)]
struct SourceStream {
    reader: Mutex<WindowReader>,
    source: Arc<dyn ByteSource>,
    cancel: Cancel,
    error: ReadError,
}

impl ISequentialStream_Impl for SourceStream_Impl {
    fn Read(&self, out: *mut c_void, len: u32, read: *mut u32) -> HRESULT {
        if out.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        // SAFETY: by the contract of `ISequentialStream::Read` there are `len` writable bytes at `out`, which nobody
        // else uses during the call. They may be uninitialized, so they are set before a slice is made of them.
        let buffer = unsafe {
            out.cast::<u8>().write_bytes(0, len as usize);
            std::slice::from_raw_parts_mut(out.cast::<u8>(), len as usize)
        };
        let mut reader = self.reader.lock();
        let mut done = 0;
        let result = loop {
            if done == buffer.len() {
                break S_OK;
            }
            match reader.read(&mut buffer[done..]) {
                Ok(0) => break S_FALSE,
                Ok(n) => done += n,
                Err(_) if self.cancel.is_cancelled() => break E_ABORT,
                Err(e) => {
                    self.error.0.lock().get_or_insert(e);
                    break STG_E_READFAULT;
                }
            }
        };
        if !read.is_null() {
            // SAFETY: not null, so the caller wants the count there.
            unsafe { *read = done as u32 };
        }
        result
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for SourceStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, new: *mut u64) -> Result<()> {
        let to = match origin {
            STREAM_SEEK_SET => SeekFrom::Start(delta as u64), // unsigned here, by the documentation
            STREAM_SEEK_CUR => SeekFrom::Current(delta),
            STREAM_SEEK_END => SeekFrom::End(delta),
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let mut reader = self.reader.lock();
        let position = reader.seek(to).map_err(|_| STG_E_INVALIDFUNCTION)?;
        if !new.is_null() {
            // SAFETY: not null, so the caller wants the position there.
            unsafe { *new = position };
        }
        Ok(())
    }

    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if out.is_null() {
            return Err(STG_E_INVALIDPOINTER.into());
        }
        let about = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: self.source.len(),
            ..Default::default()
        };
        // SAFETY: not null, and the caller gave it for exactly this structure. `write` doesn't look at what was there.
        unsafe { out.write(about) };
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        let mut reader = WindowReader::new(self.source.clone(), self.cancel.clone());
        let position = self.reader.lock().stream_position().unwrap_or(0);
        reader
            .seek(SeekFrom::Start(position))
            .map_err(|_| STG_E_INVALIDFUNCTION)?;
        Ok(SourceStream {
            reader: Mutex::new(reader),
            source: self.source.clone(),
            cancel: self.cancel.clone(),
            error: self.error.clone(),
        }
        .into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, _: Ref<'_, IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
}
