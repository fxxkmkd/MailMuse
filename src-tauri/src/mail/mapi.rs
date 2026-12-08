//! Windows MAPI (Simple MAPI, `mapi32.dll`).
//!
//! This is the Windows-native path to Exchange: whatever profile Outlook already
//! has — on-prem, Exchange Online, or a POP account — becomes a mail source
//! without asking the user for another OAuth app registration or a password.
//!
//! Two honest limits, both structural to Simple MAPI:
//!   * only the Inbox of the default profile is readable, no folders or flags;
//!   * mapi32 returns ANSI strings, so text is converted through the active
//!     code page (GBK on a Chinese Windows, CP-1252 elsewhere).
//!
//! Sending uses `MAPISendMailW`, which is Unicode end to end.

use std::path::{Path, PathBuf};

use crate::mail::mime::{Outgoing, Parsed};
use crate::model::{Account, Address, Attachment};

pub const CAPABILITY_NOTE: &str =
    "MAPI（本机）：通过已登录的 Outlook 配置文件收发 Exchange 邮件，不需要再申请 OAuth 应用。\
     只覆盖默认配置文件的收件箱。需要完整文件夹访问时请用 EWS。";

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    /* ------------------------------------------------------------- bindings */

    #[repr(C)]
    struct MapiRecipDescW {
        ul_reserved: u32,
        ul_recip_class: u32,
        lpsz_name: *mut u16,
        lpsz_address: *mut u16,
        ul_eid_size: u32,
        lp_entry_id: *mut c_void,
    }

    #[repr(C)]
    struct MapiFileDescW {
        ul_reserved: u32,
        fl_flags: u32,
        n_position: u32,
        lpsz_path_name: *mut u16,
        lpsz_file_name: *mut u16,
        lp_file_type: *mut c_void,
    }

    #[repr(C)]
    struct MapiMessageW {
        ul_reserved: u32,
        lpsz_subject: *mut u16,
        lpsz_note_text: *mut u16,
        lpsz_message_type: *mut u16,
        lpsz_date_received: *mut u16,
        lpsz_conversation_id: *mut u16,
        fl_flags: u32,
        lp_originator: *mut MapiRecipDescW,
        n_recip_count: u32,
        lp_recips: *mut MapiRecipDescW,
        n_file_count: u32,
        lp_files: *mut MapiFileDescW,
    }

    // ANSI variants, used by the read path.
    #[repr(C)]
    struct MapiRecipDescA {
        ul_reserved: u32,
        ul_recip_class: u32,
        lpsz_name: *mut u8,
        lpsz_address: *mut u8,
        ul_eid_size: u32,
        lp_entry_id: *mut c_void,
    }

    #[repr(C)]
    struct MapiFileDescA {
        ul_reserved: u32,
        fl_flags: u32,
        n_position: u32,
        lpsz_path_name: *mut u8,
        lpsz_file_name: *mut u8,
        lp_file_type: *mut c_void,
    }

    #[repr(C)]
    struct MapiMessageA {
        ul_reserved: u32,
        lpsz_subject: *mut u8,
        lpsz_note_text: *mut u8,
        lpsz_message_type: *mut u8,
        lpsz_date_received: *mut u8,
        lpsz_conversation_id: *mut u8,
        fl_flags: u32,
        lp_originator: *mut MapiRecipDescA,
        n_recip_count: u32,
        lp_recips: *mut MapiRecipDescA,
        n_file_count: u32,
        lp_files: *mut MapiFileDescA,
    }

    type LhSession = usize;

    // Bound at runtime instead of link time. Not every mingw-w64 (UCRT) install
    // ships `libmapi32.a`, and a hard import also stops the whole executable
    // from starting on a machine without Outlook. `LoadLibraryW` +
    // `GetProcAddress` removes both problems and lets `available()` report the
    // truth instead of failing to build.
    type Hmodule = *mut c_void;

    type FnLogon =
        unsafe extern "system" fn(usize, *const u8, *const u8, u32, u32, *mut LhSession) -> u32;
    type FnLogoff = unsafe extern "system" fn(LhSession, usize, u32, u32) -> u32;
    type FnSendMailW =
        unsafe extern "system" fn(LhSession, usize, *mut MapiMessageW, u32, u32) -> u32;
    type FnFindNext =
        unsafe extern "system" fn(LhSession, usize, *const u8, *const u8, u32, u32, *mut u8) -> u32;
    type FnReadMail = unsafe extern "system" fn(
        LhSession,
        usize,
        *const u8,
        u32,
        u32,
        *mut *mut MapiMessageA,
    ) -> u32;
    type FnFreeBuffer = unsafe extern "system" fn(*mut c_void) -> u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> Hmodule;
        fn GetProcAddress(module: Hmodule, name: *const u8) -> *mut c_void;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            input: *const u8,
            input_len: i32,
            output: *mut u16,
            output_len: i32,
        ) -> i32;
    }

    struct Api {
        // `MAPILogonW` does not exist; the ANSI entry point is the only one, and
        // the profile name is never localised so that is harmless.
        logon: FnLogon,
        logoff: FnLogoff,
        send_mail_w: FnSendMailW,
        find_next: FnFindNext,
        read_mail: FnReadMail,
        free_buffer: FnFreeBuffer,
    }

    // SAFETY: every pointer comes from `GetProcAddress` and is only read after a
    // null check; the module is never freed, so the pointers stay valid.
    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn symbol<T: Copy>(module: Hmodule, name: &[u8]) -> Option<T> {
        let proc = GetProcAddress(module, name.as_ptr());
        if proc.is_null() {
            return None;
        }
        debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
        Some(std::mem::transmute_copy(&proc))
    }

    fn load() -> Result<Api, String> {
        unsafe {
            let module = LoadLibraryW(wide("mapi32.dll").as_ptr());
            if module.is_null() {
                return Err("本机没有 mapi32.dll：请安装 Outlook 或 Exchange 客户端".into());
            }
            let missing = || "此 mapi32.dll 版本过旧，缺少必需的 Simple MAPI 入口".to_string();
            Ok(Api {
                logon: symbol(module, b"MAPILogon\0").ok_or_else(missing)?,
                logoff: symbol(module, b"MAPILogoff\0").ok_or_else(missing)?,
                send_mail_w: symbol(module, b"MAPISendMailW\0").ok_or_else(|| {
                    "此 Outlook 版本不支持 Unicode 发送（缺少 MAPISendMailW）".to_string()
                })?,
                find_next: symbol(module, b"MAPIFindNext\0").ok_or_else(missing)?,
                read_mail: symbol(module, b"MAPIReadMail\0").ok_or_else(missing)?,
                free_buffer: symbol(module, b"MAPIFreeBuffer\0").ok_or_else(missing)?,
            })
        }
    }

    fn api() -> Result<&'static Api, String> {
        static API: std::sync::OnceLock<Result<Api, String>> = std::sync::OnceLock::new();
        API.get_or_init(load).as_ref().map_err(|e| e.clone())
    }

    const MAPI_EXTENDED: u32 = 0x0000_0020;
    const MAPI_USE_DEFAULT: u32 = 0x0000_0040;
    const MAPI_LOGON_UI: u32 = 0x0000_0001;
    const MAPI_PEEK: u32 = 0x0000_0080;
    const MAPI_LONG_MSGID: u32 = 0x0000_4000;

    const MAPI_ORIG: u32 = 0;
    const MAPI_TO: u32 = 1;
    const MAPI_CC: u32 = 2;
    const MAPI_BCC: u32 = 3;

    fn reason(code: u32) -> String {
        let text = match code {
            0 => "成功",
            1 => "用户取消",
            2 => "MAPI 失败",
            3 => "登录失败：没有可用的 Outlook 配置文件",
            4 => "磁盘空间不足",
            5 => "内存不足",
            6 => "访问被拒绝",
            8 => "会话过多",
            9 => "当前 MAPI 客户端不支持该操作",
            10 => "无效的邮件",
            11 => "会话无效",
            12 => "超出附件大小限制",
            13 => "附件过多",
            14 => "附件找不到",
            15 => "附件无法打开",
            17 => "不支持的附件类型",
            18 => "不支持该操作",
            19 => "接收者过多",
            // Most providers return HRESULTs instead of the classic SIMPLE-MAPI codes.
            0x8000_4005 => "E_FAIL：Outlook 未安装、没有配置账户，或位数与 MailMuse 不一致",
            0x8004_011D => "配置文件的邮件服务连不上（Outlook 可能处于离线状态）",
            other if other >= 0x8000_0000 => return format!("HRESULT 0x{other:08X}"),
            _ => return format!("MAPI 错误码 {code}"),
        };
        text.to_string()
    }

    /// MAPI returns strings in the active code page, not UTF-8.
    unsafe fn ansi_to_string(ptr: *const u8) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0isize;
        while *ptr.offset(len) != 0 {
            len += 1;
            if len > 1 << 20 {
                break;
            }
        }
        if len == 0 {
            return String::new();
        }
        let needed = MultiByteToWideChar(0, 0, ptr, len as i32, ptr::null_mut(), 0);
        if needed <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(0, 0, ptr, len as i32, buffer.as_mut_ptr(), needed);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }

    struct Session(LhSession);

    impl Session {
        fn open(ui: bool) -> Result<Self, String> {
            let api = api()?;
            let mut session: LhSession = 0;
            let flags = MAPI_EXTENDED | MAPI_USE_DEFAULT | if ui { MAPI_LOGON_UI } else { 0 };
            let code = unsafe {
                (api.logon)(
                    0,
                    ptr::null(),
                    ptr::null(),
                    flags,
                    0,
                    &mut session as *mut LhSession,
                )
            };
            if code != 0 {
                return Err(format!("无法登录 MAPI：{}", reason(code)));
            }
            Ok(Self(session))
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            if let Ok(api) = api() {
                unsafe {
                    (api.logoff)(self.0, 0, 0, 0);
                }
            }
        }
    }

    pub fn available() -> bool {
        Session::open(false).is_ok()
    }

    pub fn test() -> Result<String, String> {
        let session = Session::open(false)?;
        let api = api()?;
        let mut id = vec![0u8; 600];
        let code = unsafe {
            (api.find_next)(
                session.0,
                0,
                ptr::null(),
                ptr::null(),
                MAPI_LONG_MSGID,
                0,
                id.as_mut_ptr(),
            )
        };
        if code == 0 {
            Ok("MAPI: 已连接本机 Outlook 配置文件".to_string())
        } else {
            Ok(format!("MAPI: 已连接（收件箱读取返回 {}）", reason(code)))
        }
    }

    /* ----------------------------------------------------------------- send */

    pub fn send(outgoing: &Outgoing) -> Result<String, String> {
        // MAPI only accepts attachments by path, so spill them to temp files.
        let mut temp_files: Vec<PathBuf> = Vec::new();
        let mut wide_paths: Vec<Vec<u16>> = Vec::new();
        let mut wide_names: Vec<Vec<u16>> = Vec::new();
        for file in &outgoing.attachments {
            let path = std::env::temp_dir().join(format!(
                "mailmuse-{}-{}",
                crate::util::new_id("att").trim_start_matches('_'),
                crate::util::slug(&file.filename)
            ));
            std::fs::write(&path, &file.data).map_err(|e| format!("写入临时附件失败: {e}"))?;
            wide_paths.push(wide(&path.to_string_lossy()));
            wide_names.push(wide(&file.filename));
            temp_files.push(path);
        }

        let mut files: Vec<MapiFileDescW> = wide_paths
            .iter()
            .zip(wide_names.iter())
            .map(|(path, name)| MapiFileDescW {
                ul_reserved: 0,
                fl_flags: 0,
                n_position: u32::MAX, // appended, not inline
                lpsz_path_name: path.as_ptr() as *mut u16,
                lpsz_file_name: name.as_ptr() as *mut u16,
                lp_file_type: ptr::null_mut(),
            })
            .collect();

        let mut recipients: Vec<(u32, Vec<u16>, Vec<u16>)> = Vec::new();
        for (class, list) in [
            (MAPI_TO, &outgoing.to),
            (MAPI_CC, &outgoing.cc),
            (MAPI_BCC, &outgoing.bcc),
        ] {
            for addr in list {
                let name = if addr.name.is_empty() {
                    addr.email.clone()
                } else {
                    addr.name.clone()
                };
                recipients.push((class, wide(&name), wide(&addr.email)));
            }
        }
        let mut recip_descs: Vec<MapiRecipDescW> = recipients
            .iter()
            .map(|(class, name, email)| MapiRecipDescW {
                ul_reserved: 0,
                ul_recip_class: *class,
                lpsz_name: name.as_ptr() as *mut u16,
                lpsz_address: email.as_ptr() as *mut u16,
                ul_eid_size: 0,
                lp_entry_id: ptr::null_mut(),
            })
            .collect();
        recip_descs.shrink_to_fit();

        let mut origin_name = wide(&outgoing.from.name);
        let mut origin_addr = wide(&outgoing.from.email);
        let mut originator = MapiRecipDescW {
            ul_reserved: 0,
            ul_recip_class: MAPI_ORIG,
            lpsz_name: origin_name.as_mut_ptr(),
            lpsz_address: origin_addr.as_mut_ptr(),
            ul_eid_size: 0,
            lp_entry_id: ptr::null_mut(),
        };

        let subject = wide(&outgoing.subject);
        let body = wide(&outgoing.text);

        let mut message = MapiMessageW {
            ul_reserved: 0,
            lpsz_subject: subject.as_ptr() as *mut u16,
            lpsz_note_text: body.as_ptr() as *mut u16,
            lpsz_message_type: ptr::null_mut(),
            lpsz_date_received: ptr::null_mut(),
            lpsz_conversation_id: ptr::null_mut(),
            fl_flags: 0,
            lp_originator: &mut originator as *mut MapiRecipDescW,
            n_recip_count: recip_descs.len() as u32,
            lp_recips: recip_descs.as_mut_ptr(),
            n_file_count: files.len() as u32,
            lp_files: if files.is_empty() {
                ptr::null_mut()
            } else {
                files.as_mut_ptr()
            },
        };

        let session = Session::open(false)?;
        // MAPI_DIALOG would show Outlook's compose window and hand control to the
        // user; we want the message to go out as composed in MailMuse.
        let api = api()?;
        let code =
            unsafe { (api.send_mail_w)(session.0, 0, &mut message as *mut MapiMessageW, 0, 0) };

        for path in &temp_files {
            let _ = std::fs::remove_file(path);
        }

        if code != 0 {
            return Err(format!("MAPI 发送失败：{}", reason(code)));
        }
        Ok("MAPI: 已交给本机 Outlook 发送".to_string())
    }

    /* ----------------------------------------------------------------- read */

    pub fn fetch_inbox(
        limit: u32,
        data_dir: &Path,
        message_id_prefix: &str,
    ) -> Result<Vec<(String, Parsed)>, String> {
        let session = Session::open(false)?;
        let api = api()?;
        let mut out: Vec<(String, Parsed)> = Vec::new();
        let mut seed: Option<Vec<u8>> = None;

        for _ in 0..limit {
            let mut id = vec![0u8; 1024];
            let seed_ptr = match &seed {
                Some(bytes) => bytes.as_ptr(),
                None => ptr::null(),
            };
            let code = unsafe {
                (api.find_next)(
                    session.0,
                    0,
                    ptr::null(),
                    seed_ptr,
                    MAPI_LONG_MSGID,
                    0,
                    id.as_mut_ptr(),
                )
            };
            if code != 0 {
                // MAPI_E_FAILURE here simply means "no more messages".
                break;
            }
            let raw_id = unsafe { ansi_to_string(id.as_ptr()) };
            if raw_id.is_empty() {
                break;
            }
            seed = Some(id.clone());

            let mut msg: *mut MapiMessageA = ptr::null_mut();
            let code = unsafe {
                (api.read_mail)(
                    session.0,
                    0,
                    id.as_ptr(),
                    MAPI_PEEK,
                    0,
                    &mut msg as *mut *mut MapiMessageA,
                )
            };
            if code != 0 || msg.is_null() {
                continue;
            }

            let parsed = unsafe { read_message(msg, data_dir, message_id_prefix, &raw_id) };
            unsafe {
                (api.free_buffer)(msg as *mut c_void);
            }
            if let Some(parsed) = parsed {
                out.push((raw_id, parsed));
            }
        }

        Ok(out)
    }

    unsafe fn read_message(
        msg: *mut MapiMessageA,
        data_dir: &Path,
        id_prefix: &str,
        entry_id: &str,
    ) -> Option<Parsed> {
        let m = &*msg;
        let subject = ansi_to_string(m.lpsz_subject);
        let body = ansi_to_string(m.lpsz_note_text);
        let date = ansi_to_string(m.lpsz_date_received);
        let conversation = ansi_to_string(m.lpsz_conversation_id);

        let mut from = Address::default();
        if !m.lp_originator.is_null() {
            let origin = &*m.lp_originator;
            from.name = ansi_to_string(origin.lpsz_name);
            from.email = ansi_to_string(origin.lpsz_address);
        }

        let mut to: Vec<Address> = Vec::new();
        let mut cc: Vec<Address> = Vec::new();
        if !m.lp_recips.is_null() {
            for index in 0..m.n_recip_count as usize {
                let recip = &*m.lp_recips.add(index);
                let address = Address {
                    name: ansi_to_string(recip.lpsz_name),
                    email: ansi_to_string(recip.lpsz_address),
                };
                if recip.ul_recip_class == MAPI_CC {
                    cc.push(address);
                } else if recip.ul_recip_class == MAPI_TO {
                    to.push(address);
                }
            }
        }

        // Attachments: MAPI spills each one to a temp file we must read now.
        let mut attachments: Vec<Attachment> = Vec::new();
        let message_id = format!(
            "{id_prefix}::MAPI::{}",
            short_hash(&conversation, &subject, &date)
        );
        if !m.lp_files.is_null() {
            for index in 0..m.n_file_count as usize {
                let file = &*m.lp_files.add(index);
                let path = ansi_to_string(file.lpsz_path_name);
                let name = ansi_to_string(file.lpsz_file_name);
                if path.is_empty() {
                    continue;
                }
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) if bytes.len() <= 32 * 1024 * 1024 => bytes,
                    _ => continue,
                };
                let filename = if name.is_empty() {
                    Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "attachment".into())
                } else {
                    name
                };
                let mime = guess_mime(&filename).to_string();
                crate::blob::save_attachment(
                    data_dir,
                    &format!("mapi:entry:{id_prefix}:{entry_id}"),
                    attachments.len(),
                    &bytes,
                );
                attachments.push(Attachment {
                    filename,
                    mime,
                    size: bytes.len() as u64,
                    content_id: None,
                });
                let _ = std::fs::remove_file(&path);
            }
        }

        let text = if body.trim().is_empty() {
            "(无内容)".to_string()
        } else {
            body
        };

        Some(Parsed {
            message_id,
            in_reply_to: None,
            references: vec![],
            from,
            to,
            cc,
            bcc: vec![],
            reply_to: None,
            subject: if subject.is_empty() {
                "(无主题)".to_string()
            } else {
                subject
            },
            date: if date.is_empty() {
                crate::util::now_iso()
            } else {
                date
            },
            text,
            html: None,
            attachments,
            size: 0,
            bulk: false,
            list_unsubscribe: String::new(),
            list_unsubscribe_post: false,
            raw: None,
        })
    }

    fn short_hash(conversation: &str, subject: &str, date: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in conversation
            .bytes()
            .chain(subject.bytes())
            .chain(date.bytes())
        {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    pub fn guess_mime(name: &str) -> &'static str {
        let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => "application/pdf",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "txt" | "log" | "md" => "text/plain",
            "csv" => "text/csv",
            "html" | "htm" => "text/html",
            "zip" => "application/zip",
            "doc" => "application/msword",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "ppt" => "application/vnd.ms-powerpoint",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "ics" => "text/calendar",
            "json" => "application/json",
            _ => "application/octet-stream",
        }
    }

    #[cfg(test)]
    mod layout_tests {
        use super::*;

        // A wrong field order here would corrupt Outlook's heap instead of
        // failing loudly, so pin the sizes the C headers imply on x64.
        #[test]
        #[cfg(target_pointer_width = "64")]
        fn structs_match_the_c_headers() {
            assert_eq!(std::mem::size_of::<MapiRecipDescW>(), 40);
            assert_eq!(std::mem::size_of::<MapiFileDescW>(), 40);
            assert_eq!(std::mem::size_of::<MapiMessageW>(), 96);
            assert_eq!(std::mem::size_of::<MapiMessageA>(), 96);
        }
    }
}

/* --------------------------------------------------------------- public API */

/// 0 = 还没探测, 1 = 可用, 2 = 不可用.
///
/// `MAPILogon` 在没有 Outlook 配置文件的机器上会阻塞数秒，甚至弹出系统的
/// 「没有关联的电子邮件程序」警告框。因此探测**绝不**在应用启动时自动执行，
/// 只由用户手动操作触发（点击「测试连接」、添加 MAPI 账号或对其手动同步）。
/// 首次探测后结果缓存在这里，后续调用只读这个标志，不会再触发 `MAPILogon`。
static PROBE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 惰性、幂等的探测：仅当尚未探测过时才真正执行一次 `MAPILogon`。
///
/// 调用点都在 `spawn_blocking` 里（测试 / 同步），所以这里的阻塞是安全的，
/// 不会卡住请求线程或 UI。应用启动路径**不调用**本函数。
pub fn ensure_probed() {
    use std::sync::atomic::Ordering;
    if PROBE.load(Ordering::Relaxed) != 0 {
        return;
    }
    #[cfg(windows)]
    {
        let ok = imp::available();
        PROBE.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
        if ok {
            eprintln!("[mapi] 检测到本机 MAPI 配置文件");
        }
    }
    #[cfg(not(windows))]
    {
        PROBE.store(2, Ordering::Relaxed);
    }
}

pub fn available() -> bool {
    PROBE.load(std::sync::atomic::Ordering::Relaxed) == 1
}

/// `false` 表示尚未探测（结果未知），UI 应显示为「未检测」而非「不可用」。
pub fn checked() -> bool {
    PROBE.load(std::sync::atomic::Ordering::Relaxed) != 0
}

/// 用户手动「测试连接」：真实执行 `MAPILogon` 探测并缓存结果。
pub fn test() -> Result<String, String> {
    use std::sync::atomic::Ordering;
    #[cfg(windows)]
    {
        let result = imp::test();
        PROBE.store(if result.is_ok() { 1 } else { 2 }, Ordering::Relaxed);
        result
    }
    #[cfg(not(windows))]
    {
        PROBE.store(2, Ordering::Relaxed);
        Err("MAPI 只在 Windows 上可用".into())
    }
}

pub fn send(_acc: &Account, outgoing: &Outgoing) -> Result<String, String> {
    #[cfg(windows)]
    {
        imp::send(outgoing)
    }
    #[cfg(not(windows))]
    {
        let _ = outgoing;
        Err("MAPI 只在 Windows 上可用".into())
    }
}

pub fn fetch_inbox(
    data_dir: &Path,
    account_id: &str,
    limit: u32,
) -> Result<Vec<(String, Parsed)>, String> {
    // 用户手动同步 MAPI 账号时，若尚未探测过则在此刻探测一次。
    ensure_probed();
    #[cfg(windows)]
    {
        imp::fetch_inbox(limit, data_dir, account_id)
    }
    #[cfg(not(windows))]
    {
        let _ = (data_dir, account_id, limit);
        Err("MAPI 只在 Windows 上可用".into())
    }
}
