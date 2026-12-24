//! The data object of a drag, which lets the target work in the background.
//!
//! Explorer copies before it answers a drop, unless the source says that it may do so later. Until then the source is
//! stuck in `SHDoDragDrop`, through gigabytes and through questions such as "Replace the file?". The shell's own object
//! has a switch for it, `SetAsyncMode`, but without items of its own it stays off. So this wraps it, says yes, and passes
//! on everything else.

use std::cell::Cell;

use windows::{
    Win32::{
        System::Com::{
            FORMATETC, IAdviseSink, IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC,
            IEnumSTATDATA, STGMEDIUM,
        },
        UI::Shell::{IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl},
    },
    core::{BOOL, HRESULT, Ref, Result, implement},
};

/// Wraps the shell's object. Use what this gives from then on.
pub fn in_background(shell: IDataObject) -> IDataObject {
    DragData {
        shell,
        working: Cell::new(false),
    }
    .into()
}

/// Not agile: the shell's object belongs to the main thread, and calls of other programs have to go there.
#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct DragData {
    shell: IDataObject,
    working: Cell<bool>,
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
        unsafe { self.shell.SetData(format, medium, release.as_bool()) }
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
        log::debug!("the target of a drag has finished: {result:?}, effects {effects}");
        self.working.set(false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::ole::{self, Ole};
    use windows::{Win32::UI::Shell::SHCreateDataObject, core::Interface};

    #[test]
    fn passes_data_on_and_says_yes() {
        let _ole = Ole::start().unwrap();
        // SAFETY: OLE is there, and outlives the objects.
        unsafe {
            let shell: IDataObject = SHCreateDataObject(None, None, None::<&IDataObject>).unwrap();
            let data = in_background(shell.clone());
            let format = ole::format(windows::core::w!("Bex test"));
            ole::set(&data, format, b"text").unwrap();
            assert_eq!(&ole::get(&shell, format).unwrap()[..4], b"text");
            assert_eq!(&ole::get(&data, format).unwrap()[..4], b"text");
            let background: IDataObjectAsyncCapability = data.cast().unwrap();
            assert!(background.GetAsyncMode().unwrap().as_bool());
        }
    }
}
