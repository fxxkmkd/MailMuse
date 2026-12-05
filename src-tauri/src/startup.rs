//! Per-user launch-at-sign-in integration.

#[cfg(windows)]
pub fn set_enabled(_app: &tauri::AppHandle, enabled: bool) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    let key_name: Vec<u16> = RUN_KEY.encode_utf16().chain(Some(0)).collect();
    let value_name: Vec<u16> = "MailMuse".encode_utf16().chain(Some(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    anyhow::ensure!(status == 0, "无法打开 Windows 启动项（错误码 {status}）");

    let result = if enabled {
        let exe = std::env::current_exe()?;
        let mut command = format!("\"{}\"", exe.display())
            .encode_utf16()
            .collect::<Vec<_>>();
        command.push(0);
        let bytes =
            unsafe { std::slice::from_raw_parts(command.as_ptr().cast::<u8>(), command.len() * 2) };
        let status = unsafe {
            RegSetValueExW(
                key,
                value_name.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        anyhow::ensure!(status == 0, "无法写入 Windows 启动项（错误码 {status}）");
        Ok(())
    } else {
        let status = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        // ERROR_FILE_NOT_FOUND means startup was already disabled.
        anyhow::ensure!(
            status == 0 || status == 2,
            "无法删除 Windows 启动项（错误码 {status}）"
        );
        Ok(())
    };
    unsafe { RegCloseKey(key) };
    result
}

#[cfg(not(windows))]
pub fn set_enabled(_app: &tauri::AppHandle, _enabled: bool) -> anyhow::Result<()> {
    Ok(())
}
