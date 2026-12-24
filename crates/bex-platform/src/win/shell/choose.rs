//! Windows' own dialog to choose a folder, which GPUI has too, but without a place to start at and a box to tick.

use bex_core::{
    error::{Error, Result},
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IBindCtx},
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
            IFileDialogCustomize, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
            SIGDN_FILESYSPATH,
        },
    },
    core::{HSTRING, Interface},
};

use super::{
    super::{error, pcwstr},
    connect::back_to,
    items::{shell_name, window_or_none},
};
use crate::{ChosenFolder, FolderQuestion, Owner};

/// Our own number for the box to tick.
const OPTION: u32 = 1;

/// Shows the dialog, and returns when it is closed.
pub fn choose_folder(owner: Owner, question: &FolderQuestion) -> Result<ChosenFolder> {
    // SAFETY: all objects belong to this thread, and the texts live until the calls return.
    let (chosen, option) = unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(error)?;
        let options = dialog.GetOptions().map_err(error)?
            | FOS_PICKFOLDERS
            | FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST;
        dialog.SetOptions(options).map_err(error)?;
        dialog
            .SetOkButtonLabel(&HSTRING::from(&question.button))
            .map_err(error)?;
        if let Some(start) = &question.start {
            // The dialog is of use without it.
            if let Err(e) = item(start).and_then(|item| dialog.SetFolder(&item).map_err(error)) {
                log::debug!("the dialog doesn't start at the folder: {e}");
            }
        }
        let custom: IFileDialogCustomize = dialog.cast().map_err(error)?;
        if let Some((name, ticked)) = &question.option {
            custom
                .AddCheckButton(OPTION, &HSTRING::from(name), *ticked)
                .map_err(error)?;
        }
        let shown = dialog.Show(window_or_none(owner));
        back_to(owner);
        match shown {
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Err(Error::cancelled()),
            shown => shown.map_err(error)?,
        }
        let option = question.option.is_some()
            && custom.GetCheckButtonState(OPTION).map_err(error)?.as_bool();
        (dialog.GetResult().map_err(error)?, option)
    };
    // SAFETY: the text is ours to free, and is copied before that.
    let folder = unsafe {
        let name = chosen.GetDisplayName(SIGDN_FILESYSPATH).map_err(error)?;
        let folder = LocalPath::from_utf16(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        folder
    };
    Ok(ChosenFolder {
        folder: folder.ok_or_else(Error::unsupported)?,
        option,
    })
}

fn item(folder: &LocalPath) -> Result<IShellItem> {
    let name = shell_name(folder)?;
    // SAFETY: the name ends with a zero and outlives the call.
    unsafe { SHCreateItemFromParsingName(pcwstr(&name), None::<&IBindCtx>) }.map_err(error)
}
