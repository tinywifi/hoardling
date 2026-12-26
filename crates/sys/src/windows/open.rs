use crate::Error;
use crate::open::cannot_open;
use std::path::Path;
use std::ptr::null_mut;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName};
use windows::core::HSTRING;

pub(crate) fn mark(path: &Path) -> Result<(), Error> {
    let path = HSTRING::from(path);
    let mut item = null_mut();
    // SAFETY: the name outlives the call, the item is freed once, and a null one is allowed there.
    // COM is only released if it was set up here. It can be set up already, which is fine.
    let marked = unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        // Without a list of files it marks the item itself, in the folder that holds it.
        let marked = SHParseDisplayName(&path, None, &mut item, 0, None)
            .and_then(|()| SHOpenFolderAndSelectItems(item, None, 0));
        ILFree(Some(item));
        if com.is_ok() {
            CoUninitialize();
        }
        marked
    };
    marked.map_err(cannot_open)
}
