//! The data object of a drag, and of files that were cut.
//!
//! It is the shell's own, because that one takes in whatever targets and the drag image put into it, with two additions:
//!
//! - **The target may work in the background.** Explorer copies before it answers a drop, unless the source says that it
//!   may do so later. Until then the source is stuck in `SHDoDragDrop`, through gigabytes and through questions such as
//!   "Replace the file?". The shell's object has a switch for it, `SetAsyncMode`, but without items of its own it stays
//!   off. So this says yes.
//! - **It passes on what the target says when it is done.** That is how a cut ends when another program pastes it.

use std::cell::Cell;

use bex_core::error::Result as BexResult;

use windows::{
    Win32::{
        System::Com::{
            FORMATETC, IAdviseSink, IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC,
            IEnumSTATDATA, STGMEDIUM,
        },
        UI::Shell::{
            CFSTR_LOGICALPERFORMEDDROPEFFECT, CFSTR_PASTESUCCEEDED, CFSTR_PERFORMEDDROPEFFECT,
            IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateDataObject,
        },
    },
    core::{BOOL, HRESULT, Ref, Result, implement},
};

use super::{error, ole};
use crate::DropEffects;

/// Hears what the target says it has done, as often as it says something. Runs inside a call of the target.
pub type Heard = Box<dyn Fn(DropEffects)>;

/// An object with some formats. OLE has to be there on this thread, which the object belongs to from then on.
pub fn new(formats: &[(u32, &[u8])], heard: Option<Heard>) -> BexResult<IDataObject> {
    // SAFETY: creates an object without items: looking those up would touch the disk.
    let shell: IDataObject =
        unsafe { SHCreateDataObject(None, None, None::<&IDataObject>) }.map_err(error)?;
    for (format, bytes) in formats {
        ole::set(&shell, *format, bytes).map_err(error)?;
    }
    let working = Cell::new(false);
    Ok(DragData {
        shell,
        working,
        heard,
    }
    .into())
}

/// Not agile: the shell's object belongs to the main thread, and calls of other programs have to go there.
#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct DragData {
    shell: IDataObject,
    working: Cell<bool>,
    heard: Option<Heard>,
}

impl DragData {
    /// The target has put something into the object.
    fn listen(&self, format: u32) {
        let Some(heard) = &self.heard else { return };
        let names = [
            CFSTR_PERFORMEDDROPEFFECT,
            CFSTR_LOGICALPERFORMEDDROPEFFECT,
            CFSTR_PASTESUCCEEDED,
        ];
        if names.into_iter().any(|name| ole::format(name) == format)
            && let Some(bytes) = ole::get(&self.shell, format)
            && let Some(effect) = ole::number(&bytes)
        {
            heard(DropEffects::from_bits_truncate(effect));
        }
    }
}

// SAFETY, for all of these: the arguments are passed on as they came, to the same method of the same interface.
#[allow(non_snake_case)]
impl IDataObject_Impl for DragData_Impl {
    fn GetData(&self, format: *const FORMATETC) -> Result<STGMEDIUM> {
        unsafe { self.shell.GetData(format) }
    }

    fn GetDataHere(&self, format: *const FORMATETC, medium: *mut STGMEDIUM) -> Result<()> {
        unsafe { self.shell.GetDataHere(format, medium) }
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        unsafe { self.shell.QueryGetData(format) }
    }

    fn GetCanonicalFormatEtc(&self, from: *const FORMATETC, to: *mut FORMATETC) -> HRESULT {
        unsafe { self.shell.GetCanonicalFormatEtc(from, to) }
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> Result<()> {
        // The description of the format is still there: it stays the caller's.
        unsafe {
            self.shell.SetData(format, medium, release.as_bool())?;
            self.listen(u32::from((*format).cfFormat));
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        unsafe { self.shell.EnumFormatEtc(direction) }
    }

    fn DAdvise(&self, format: *const FORMATETC, flags: u32, sink: Ref<IAdviseSink>) -> Result<u32> {
        unsafe { self.shell.DAdvise(format, flags, sink.as_ref()) }
    }

    fn DUnadvise(&self, connection: u32) -> Result<()> {
        unsafe { self.shell.DUnadvise(connection) }
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        unsafe { self.shell.EnumDAdvise() }
    }
}

#[allow(non_snake_case)]
impl IDataObjectAsyncCapability_Impl for DragData_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> Result<()> {
        Ok(()) // nobody but the source may, and that is us
    }

    fn GetAsyncMode(&self) -> Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _: Ref<IBindCtx>) -> Result<()> {
        self.working.set(true);
        Ok(())
    }

    fn InOperation(&self) -> Result<BOOL> {
        Ok(self.working.get().into())
    }

    fn EndOperation(&self, result: HRESULT, _: Ref<IBindCtx>, effects: u32) -> Result<()> {
        log::debug!("the target has finished: {result:?}, effects {effects}");
        self.working.set(false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::ole::Ole;
    use std::{cell::RefCell, rc::Rc};
    use windows::core::{Interface, w};

    #[test]
    fn keeps_data_and_says_yes() {
        let _ole = Ole::start().unwrap();
        let (first, second) = (ole::format(w!("Bex test 1")), ole::format(w!("Bex test 2")));
        let data = new(&[(first, b"text")], None).unwrap();
        ole::set(&data, second, b"more").unwrap();
        assert_eq!(&ole::get(&data, first).unwrap()[..4], b"text");
        assert_eq!(&ole::get(&data, second).unwrap()[..4], b"more");
        let background: IDataObjectAsyncCapability = data.cast().unwrap();
        // SAFETY: only asks.
        assert!(unsafe { background.GetAsyncMode() }.unwrap().as_bool());
    }

    #[test]
    fn hears_what_the_target_did() {
        let _ole = Ole::start().unwrap();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let all = heard.clone();
        let data = new(&[], Some(Box::new(move |e| all.borrow_mut().push(e)))).unwrap();
        let say = |name, effect: DropEffects| {
            ole::set(&data, ole::format(name), &effect.bits().to_le_bytes()).unwrap();
        };
        say(w!("Bex test 1"), DropEffects::LINK);
        say(CFSTR_PERFORMEDDROPEFFECT, DropEffects::empty());
        say(CFSTR_LOGICALPERFORMEDDROPEFFECT, DropEffects::MOVE);
        assert_eq!(*heard.borrow(), [DropEffects::empty(), DropEffects::MOVE]);
    }
}
