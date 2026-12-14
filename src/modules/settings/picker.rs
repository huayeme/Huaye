use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Picker {
    Theme,
    Directory,
}

#[cfg(windows)]
pub(super) fn owner(frame: &eframe::Frame) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub(super) fn owner(_: &eframe::Frame) -> Option<isize> {
    None
}

#[cfg(windows)]
pub(super) fn choose(
    kind: Picker,
    owner: Option<isize>,
    folder: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
        FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // This guard is created and dropped on the picker thread.
            unsafe { CoUninitialize() };
        }
    }

    let run = || -> windows::core::Result<Option<PathBuf>> {
        // The dialog and all of its COM objects stay in this worker's STA.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let _apartment = Apartment;
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let options =
                FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR | FOS_DONTADDTORECENT;
            match kind {
                Picker::Theme => {
                    dialog.SetTitle(w!("选择主题文件"))?;
                    dialog.SetOptions(options | FOS_FILEMUSTEXIST)?;
                    dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                        pszName: w!("JSON 文件 (*.json)"),
                        pszSpec: w!("*.json"),
                    }])?;
                }
                Picker::Directory => {
                    dialog.SetTitle(w!("选择自动保存目录"))?;
                    dialog.SetOptions(options | FOS_PICKFOLDERS)?;
                }
            }
            if let Some(folder) = folder {
                // A new portable captures directory may not exist yet. Start at its parent.
                let folder = folder.ancestors().find(|candidate| candidate.is_dir());
                if let Some(folder) = folder {
                    let readable_path = folder.to_str().map(|_| super::display_path(folder));
                    let path = readable_path
                        .as_deref()
                        .map(std::ffi::OsStr::new)
                        .unwrap_or_else(|| folder.as_os_str());
                    let wide: Vec<_> = path.encode_wide().chain([0]).collect();
                    if let Ok(item) =
                        SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
                    {
                        let _ = dialog.SetFolder(&item);
                    }
                }
            }
            let owner = owner.map(|raw| HWND(raw as *mut std::ffi::c_void));
            if let Err(error) = dialog.Show(owner) {
                return if error.code() == ERROR_CANCELLED.to_hresult() {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let display_name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = std::ffi::OsString::from_wide(display_name.as_wide());
            CoTaskMemFree(Some(display_name.as_ptr().cast()));
            Ok(Some(PathBuf::from(path)))
        }
    };
    run().map_err(|error| format!("无法打开或读取文件选择器：{error}"))
}

#[cfg(not(windows))]
pub(super) fn choose(
    _: Picker,
    _: Option<isize>,
    _: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    Err("原生选择器仅在 Windows 上可用".to_owned())
}
