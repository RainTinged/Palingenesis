//! 高级安装选项的离线落地：unattend、注册表 hive、.reg 导入、钩子与清盘。
//!
//! 所有操作都针对目标系统离线卷（`{target}:\Windows\...`），不修改当前 PE/宿主系统。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 注册表默认备份目录（位于存储分区，不写将被格式化的目标盘）。
pub const REG_BACKUP_SUBDIR: &str = "\\Palingenesis\\RegBackup";

/// 备份目录解析结果：`store_rel` 非空时写 `{store}:{store_rel}`，
/// 为空时写 `absolute`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegBackupDir {
    pub store_rel: Option<String>,
    pub absolute: String,
    pub note: Option<String>,
}

fn reg_backup_fallback(store: char, reason: &str) -> RegBackupDir {
    let abs = format!("{store}:{REG_BACKUP_SUBDIR}");
    RegBackupDir {
        store_rel: Some(REG_BACKUP_SUBDIR.to_string()),
        note: Some(format!("{reason}，已改用存储分区默认目录：{abs}")),
        absolute: abs,
    }
}

/// 解析设置里的注册表备份目录。
///
/// 规则：
/// - 留空 → 存储分区 `\Palingenesis\RegBackup`（重装格式化目标盘不会丢）；
/// - 选在存储分区上（含相对路径）→ 记相对路径，PE 里盘符变化也能跟着存储分区走；
/// - 选在目标分区上 → 不安全，自动改回存储分区默认目录；
/// - 勾了「清空其他磁盘」时选在其他盘 → 可能被一并清掉，自动改回存储分区默认目录；
/// - 其余绝对路径保留，但目录不可写时运行期会再回退到存储分区默认目录。
pub fn resolve_reg_backup_dir(
    store: char,
    target_letter: Option<char>,
    picked: &str,
    clear_other_disks: bool,
) -> RegBackupDir {
    let store = store.to_ascii_uppercase();
    let fallback_abs = format!("{store}:{REG_BACKUP_SUBDIR}");
    let input = picked.trim().replace('/', "\\");
    let input = input.trim();
    if input.is_empty() || input.eq_ignore_ascii_case(REG_BACKUP_SUBDIR) {
        return RegBackupDir {
            store_rel: Some(REG_BACKUP_SUBDIR.to_string()),
            absolute: fallback_abs,
            note: None,
        };
    }
    // UNC 网络路径：保留绝对路径（除非启用清空其他硬盘）
    if let Some(rest) = input.strip_prefix("\\\\") {
        if rest.is_empty() {
            return reg_backup_fallback(store, "注册表备份目录无效");
        }
        if clear_other_disks {
            return reg_backup_fallback(store, "已开启清空其他硬盘，网络备份目录可能不可用");
        }
        let abs = input.trim_end_matches('\\');
        let abs = if abs.is_empty() || abs == "\\\\" {
            input.to_string()
        } else {
            abs.to_string()
        };
        return RegBackupDir {
            store_rel: None,
            absolute: abs,
            note: None,
        };
    }
    let b = input.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let vol = (b[0] as char).to_ascii_uppercase();
        if b.len() > 2 && b[2] != b'\\' {
            return reg_backup_fallback(store, "注册表备份目录格式无效");
        }
        let rest = if b.len() == 2 { "\\" } else { &input[2..] };
        let rest = if rest == "\\" {
            "\\".to_string()
        } else {
            rest.trim_end_matches('\\').to_string()
        };
        if rest == "\\" {
            return reg_backup_fallback(store, "注册表备份目录不能是磁盘根目录");
        }
        let is_target = target_letter
            .map(|t| t.to_ascii_uppercase() == vol)
            .unwrap_or(false);
        if is_target {
            return reg_backup_fallback(store, "所选注册表备份目录位于将被格式化的目标分区");
        }
        if vol == store {
            return RegBackupDir {
                store_rel: Some(rest.clone()),
                absolute: format!("{store}:{rest}"),
                note: None,
            };
        }
        if clear_other_disks {
            return reg_backup_fallback(
                store,
                "已开启清空其他硬盘，所选注册表备份目录所在磁盘会被清空",
            );
        }
        return RegBackupDir {
            store_rel: None,
            absolute: format!("{vol}:{rest}"),
            note: None,
        };
    }
    // 相对路径（含单个前导 `\`）：按存储分区相对目录处理
    let rel = input.trim_start_matches('\\').trim_end_matches('\\');
    if rel.is_empty() {
        return reg_backup_fallback(store, "注册表备份目录无效");
    }
    let rel = format!("\\{rel}");
    RegBackupDir {
        absolute: format!("{store}:{rel}"),
        store_rel: Some(rel),
        note: None,
    }
}

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HookCmd {
    pub cmd: String,
    pub args: String,
    pub hidden: bool,
    pub wait: bool,
    pub fail_abort: bool,
}

impl HookCmd {
    pub fn new() -> Self {
        Self {
            cmd: String::new(),
            args: String::new(),
            hidden: true,
            wait: true,
            fail_abort: true,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.cmd.trim().is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallOptions {
    pub computer_name: String,
    pub username: String,
    pub password: String,
    /// 无人值守：跳过 OOBE 页面、一次性自动登录并完成首次设置。
    pub unattended: bool,
    pub reg_files: Vec<String>,
    /// 原注册表备份目录（空 = 存储分区默认 `\Palingenesis\RegBackup`）
    pub reg_backup_dir: String,
    /// 桌面准备阶段换算出的存储分区相对路径（非空时优先按存储分区解析）
    pub reg_backup_store_rel: String,
    /// 备份目录是否已在桌面准备阶段解析过（避免 PE 阶段盘符变化时重复换算）
    pub reg_backup_resolved: bool,
    pub desktop_this_pc: bool,
    pub disable_uac: bool,
    pub block_bitlocker_auto: bool,
    pub bypass_nro: bool,
    /// 用户曾勾选 BypassNRO 后又被「无人值守优先」规则互斥覆盖（计划里显示“跳过 · 二选一”，不计失败）。
    pub bypass_nro_conflict: bool,
    pub bypass_win11_hw: bool,
    pub hook_after_apply: Option<HookCmd>,
    pub hook_setup: Option<HookCmd>,
    pub hook_first_logon: Option<HookCmd>,
    pub clear_other_disks: bool,
    /// G9 桌面阶段确认过的目标磁盘稳定标识（不是盘符；系统端重新枚举后校验）。
    pub g9_disk_ids: Vec<String>,
    pub g9_disk_names: Vec<String>,
    /// PE 修复箱（第 3 张卡 PE 内附加操作 + 进入系统后首次启动自清理）。
    pub pe_rescue: bool,
    /// 单 C 盘方案②：部署成功后由系统端收尾把 D 融回 C。
    pub single_c_plan2: bool,
    /// 方案②临时存储分区盘符（如 "D:"）。
    pub d_partition: String,
    /// 全盘格式化软件护航（仅用户显式选择含软件所在盘的全盘清理时）。
    pub full_disk_wipe: bool,
    /// 软件主体目录（exe / Tools / Licenses / 配置）。
    pub escort_source_dir: String,
    /// 护航清盘目标磁盘稳定标识（只清用户确认过的磁盘）。
    pub escort_disk_ids: Vec<String>,
    /// 永远排除的保护盘稳定标识（目标盘、存储盘、程序/PE 启动盘、C 盘系统盘）。
    pub protected_disk_ids: Vec<String>,
    pub force_nvme: bool,
    pub force_usb3_all: bool,
    pub force_storage_controller: bool,
}

/// 校验计算机名：为空表示不修改。规则与 Windows 本地计算机名一致。
pub fn validate_computer_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    if name.chars().count() > 15 {
        return Err("计算机名最多 15 个字符".into());
    }
    if name.chars().any(|c| r#"\/:*?"<>|"#.contains(c)) {
        return Err("计算机名不能包含 \\ / : * ? \" < > |".into());
    }
    if name.chars().all(|c| c.is_ascii_digit()) {
        return Err("计算机名不能全部是数字".into());
    }
    Ok(())
}

/// 校验本地用户名：为空表示不创建新账户。
pub fn validate_username(user: &str) -> Result<(), String> {
    let user = user.trim();
    if user.is_empty() {
        return Ok(());
    }
    if user.chars().count() > 20 {
        return Err("用户名最多 20 个字符".into());
    }
    if user
        .chars()
        .any(|c| c.is_control() || "\"/\\[]:;|=,+*?<>@".contains(c))
    {
        return Err("用户名不能包含 \" / \\ [ ] : ; | = , + * ? < > @ 或控制字符".into());
    }
    if user.ends_with('.') {
        return Err("用户名不能以句点结尾".into());
    }
    Ok(())
}

impl InstallOptions {
    /// 实际生效的用户名：无人值守且用户名留空时，用 Windows 内置管理员账户名 Administrator。
    pub fn effective_username(&self) -> &str {
        let u = self.username.trim();
        if u.is_empty() && self.unattended {
            "Administrator"
        } else {
            u
        }
    }

    /// 核心兜底：无人值守开启时，忽略互斥的「跳过 Win11 联网账户要求」；
    /// 用户名为空则补成 Administrator（WinNTSetup 模板语义）。
    pub fn normalize_unattended(&mut self) {
        if self.unattended {
            self.bypass_nro = false;
            if self.username.trim().is_empty() {
                self.username = "Administrator".to_string();
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.computer_name.trim().is_empty()
            && self.username.trim().is_empty()
            && !self.unattended
            && self.reg_files.is_empty()
            && !self.desktop_this_pc
            && !self.disable_uac
            && !self.block_bitlocker_auto
            && !self.bypass_nro
            && !self.bypass_win11_hw
            && self
                .hook_after_apply
                .as_ref()
                .map(|h| h.is_empty())
                .unwrap_or(true)
            && self
                .hook_setup
                .as_ref()
                .map(|h| h.is_empty())
                .unwrap_or(true)
            && self
                .hook_first_logon
                .as_ref()
                .map(|h| h.is_empty())
                .unwrap_or(true)
            && !self.clear_other_disks
            && !self.pe_rescue
            && !self.single_c_plan2
            && !self.full_disk_wipe
            && !self.force_nvme
            && !self.force_usb3_all
            && !self.force_storage_controller
    }
}

// ---------------------------------------------------------------- win32 宽字符

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

// ---------------------------------------------------------------- 离线 hive

struct Hive {
    sub: String,
    loaded: bool,
}

/// 打开文件/目录并读取系统文件身份（卷序列号 + 文件索引）。
/// 路径不存在返回 `Ok(None)`；其它无法确认的情况一律返回 `Err`，调用方按失败处理（fail closed）。
#[cfg(windows)]
fn file_identity(path: &Path) -> Result<Option<(u32, u64)>, String> {
    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_DIRECTORY, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_NORMAL,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let shown = path.to_string_lossy().to_string();
    let w = wide(&shown);
    // FILE_FLAG_BACKUP_SEMANTICS 让目录也能取身份；共享读写删，避免和占用方冲突。
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    };
    let h = match h {
        Ok(h) => h,
        Err(e) => {
            let code = e.code();
            // 文件/父路径不存在，或中间分量不是目录：该路径不可能指向已存在文件。
            if code == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
                || code == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
                || code == HRESULT::from_win32(ERROR_DIRECTORY.0)
            {
                return Ok(None);
            }
            return Err(format!("打开 {shown} 失败：{e}"));
        }
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let r = unsafe { GetFileInformationByHandle(h, &mut info) };
    let _ = unsafe { CloseHandle(h) };
    r.map_err(|e| format!("读取 {shown} 的文件身份失败：{e}"))?;
    Ok(Some((
        info.dwVolumeSerialNumber,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    )))
}

/// 复制一次原 hive 到备份目录；已有备份不覆盖，且必须确认已有备份不是源 hive 本身。
#[cfg(windows)]
fn backup_hive_once(
    src: &str,
    name: &str,
    dir: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let bak = dir.join(name);
    // 目标与源 hive 的路径写法可能不同（大小写、短名、`\\?\\`、硬链接等），
    // 必须按文件身份确认不是同一文件；无法可靠确认时直接失败。
    match same_windows_path(&bak, Path::new(src)) {
        Ok(true) => {
            let msg = format!(
                "注册表备份目标与原 hive 是同一文件，拒绝覆盖：{}",
                bak.display()
            );
            log(&msg);
            return Err(msg);
        }
        Ok(false) => {}
        Err(e) => {
            let msg = format!("无法校验注册表备份目标 {}：{e}", bak.display());
            log(&msg);
            return Err(msg);
        }
    }
    // 已有备份（已确认不是源 hive）保留不覆盖；但目标不是普通文件时不能当备份用。
    match std::fs::metadata(&bak) {
        Ok(m) if m.is_file() => return Ok(()),
        Ok(_) => {
            let msg = format!("注册表备份目标已存在但不是文件：{}", bak.display());
            log(&msg);
            return Err(msg);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            let msg = format!("无法检查注册表备份目标 {}：{e}", bak.display());
            log(&msg);
            return Err(msg);
        }
    }
    if let Err(e) = std::fs::create_dir_all(dir) {
        let msg = format!("注册表备份目录不可用：{}（{e}）", dir.display());
        log(&msg);
        return Err(msg);
    }
    let mut src_f = match std::fs::File::open(src) {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("备份原注册表失败：{src} → {}：{e}", bak.display());
            log(&msg);
            return Err(msg);
        }
    };
    // create_new：目标在检查之后才出现（包括硬链接到源 hive）时也不覆盖，直接失败。
    let mut bak_f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&bak)
    {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("创建注册表备份失败：{}：{e}", bak.display());
            log(&msg);
            return Err(msg);
        }
    };
    match std::io::copy(&mut src_f, &mut bak_f) {
        Ok(_) => {
            log(&format!("已备份原注册表：{src} → {}", bak.display()));
            Ok(())
        }
        Err(e) => {
            drop(bak_f);
            // 目标是本次 create_new 新建的，失败时清掉半成品，避免下次被误当成已有备份。
            let _ = std::fs::remove_file(&bak);
            let msg = format!("备份原注册表失败：{src} → {}：{e}", bak.display());
            log(&msg);
            Err(msg)
        }
    }
}

/// 注册表备份自动回退到存储分区默认目录时，PE 续跑屏卡片显示的运行时语句。
pub const REG_FALLBACK_RUNTIME_MSG: &str = "已自动回退到存储分区默认目录，正在写入离线注册表…";

/// 实际使用的备份目录：`primary` 为设置目录，失败/撞原目录时回退到 `fallback`
///（存储分区默认目录，永不回退到会被格式化的目标盘）。
/// `on_fallback` 用于回退发生时实时通知调用方（界面更新当前动作行）；细节仍只写日志。
struct RegBackupPlan<'a> {
    primary: String,
    fallback: String,
    on_fallback: std::cell::RefCell<Box<dyn FnMut() + 'a>>,
}

impl<'a> RegBackupPlan<'a> {
    fn new(primary: String, fallback: String, on_fallback: Box<dyn FnMut() + 'a>) -> Self {
        Self {
            primary,
            fallback,
            on_fallback: std::cell::RefCell::new(on_fallback),
        }
    }

    fn notify_fallback(&self) {
        (self.on_fallback.borrow_mut())();
    }
}

/// 判断两个路径是否指向同一文件：按系统文件身份（卷序列号 + 文件索引）比较。
/// 大小写、正反斜杠、尾随分隔符、`config\.`、短名（8.3）、`\\?\\` 前缀、
/// 符号链接/硬链接等写法都不能绕过；任一侧不存在返回 `Ok(false)`，
/// 无法可靠确认时返回 `Err`（调用方必须中止，不能继续 Mod hive）。
#[cfg(windows)]
fn same_windows_path(a: &Path, b: &Path) -> Result<bool, String> {
    match (file_identity(a)?, file_identity(b)?) {
        (Some(a), Some(b)) => Ok(a == b),
        _ => Ok(false),
    }
}

/// 写入前把原 hive 备份到 `plan.primary`；不可用时回退 `plan.fallback`。
/// 同一 hive 只备份一次，已有备份不覆盖；备份目标与源 hive 是同一文件时拒绝并使用安全回退目录。
#[cfg(windows)]
fn backup_hive_file(
    target: char,
    rel: &str,
    plan: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let src = format!("{target}:\\{rel}");
    if !Path::new(&src).is_file() {
        return Ok(());
    }
    let name = Path::new(rel)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("hive");
    let fallback = PathBuf::from(plan.fallback.trim());
    let mut dir = PathBuf::from(plan.primary.trim());
    // 备份目录为空，或备份目标就是源 hive（含 `config\.`、短名、`\\?\\` 等别名）时，
    // 改用安全回退目录，避免把原文件当成备份或覆盖原文件。
    if dir.as_os_str().is_empty() {
        dir = fallback.clone();
        plan.notify_fallback();
    } else if let Ok(true) = same_windows_path(&dir.join(name), Path::new(&src)) {
        // 目标与源是同一文件（或别名）→ 换安全回退目录。
        dir = fallback.clone();
        plan.notify_fallback();
    }
    // 目标不存在/不同则用主目录；校验出错交由 backup_hive_once fail closed，随后按不可用回退。
    if backup_hive_once(&src, name, &dir, log).is_ok() {
        return Ok(());
    }
    if fallback != dir {
        log(&format!(
            "改用存储分区默认注册表备份目录：{}",
            fallback.display()
        ));
        plan.notify_fallback();
        if backup_hive_once(&src, name, &fallback, log).is_ok() {
            return Ok(());
        }
    }
    Err(format!("无法备份原注册表：{src}，已中止写入"))
}

#[cfg(windows)]
impl Hive {
    fn load(
        target: char,
        rel: &str,
        sub: &str,
        plan: &RegBackupPlan<'_>,
        log: &mut dyn FnMut(&str),
    ) -> Result<Self, String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RegLoadKeyW, RegUnLoadKeyW, HKEY_LOCAL_MACHINE};
        let path = format!("{target}:\\{rel}");
        if !Path::new(&path).is_file() {
            return Err(format!("找不到离线 hive：{path}"));
        }
        // P2-17：依赖备份/还原特权的动作前必须确认启用成功，失败直接中止（不再静默忽略）。
        crate::enable_privileges(&["SeRestorePrivilege", "SeBackupPrivilege"])
            .map_err(|e| format!("无法启用注册表备份/还原特权，已中止：{e}"))?;
        backup_hive_file(target, rel, plan, log)?;
        let sw = wide(sub);
        let pw = wide(&path);
        unsafe {
            let _ = RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(sw.as_ptr()));
        }
        let r =
            unsafe { RegLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(sw.as_ptr()), PCWSTR(pw.as_ptr())) };
        if r != ERROR_SUCCESS {
            return Err(format!("加载离线 hive 失败：{path}（错误 {}）", r.0));
        }
        log(&format!("离线 hive 已加载：{path} → HKLM\\{sub}"));
        Ok(Self {
            sub: sub.to_string(),
            loaded: true,
        })
    }

    fn root(&self) -> windows::Win32::System::Registry::HKEY {
        use windows::Win32::System::Registry::{
            RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS,
        };
        let path = wide(&self.sub);
        let mut h = HKEY::default();
        let r = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                windows::core::PCWSTR(path.as_ptr()),
                0,
                KEY_ALL_ACCESS,
                &mut h,
            )
        };
        if r.is_ok() {
            h
        } else {
            HKEY::default()
        }
    }

    fn set_bytes(
        &self,
        subkey: &str,
        name: Option<&str>,
        ty: windows::Win32::System::Registry::REG_VALUE_TYPE,
        data: &[u8],
    ) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, KEY_ALL_ACCESS, KEY_WRITE,
            REG_OPTION_NON_VOLATILE,
        };
        let root = self.root();
        if root.is_invalid() {
            return Err(format!("打开离线 hive 根失败：{}", self.sub));
        }
        let mut h = windows::Win32::System::Registry::HKEY::default();
        let sk = wide(subkey);
        let r = unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR(sk.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS | KEY_WRITE,
                None,
                &mut h,
                None,
            )
        };
        let _ = unsafe { RegCloseKey(root) };
        if r.is_err() {
            return Err(format!("创建离线注册表键失败：{subkey}（错误 {}）", r.0));
        }
        let name_w = name.map(wide);
        let r = unsafe {
            RegSetValueExW(
                h,
                name_w
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                0,
                ty,
                Some(data),
            )
        };
        let _ = unsafe { RegCloseKey(h) };
        if r.is_err() {
            return Err(format!(
                "写离线注册表值失败：{subkey}\\{name:?}（错误 {}）",
                r.0
            ));
        }
        Ok(())
    }

    fn get_dword(&self, subkey: &str, name: &str) -> Option<u32> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_DWORD, REG_VALUE_TYPE,
        };
        let root = self.root();
        if root.is_invalid() {
            return None;
        }
        let sk = wide(subkey);
        let mut h = HKEY::default();
        let r = unsafe { RegOpenKeyExW(root, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut h) };
        let _ = unsafe { RegCloseKey(root) };
        if r.is_err() {
            return None;
        }
        let nw = wide(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = [0u8; 4];
        let mut len = data.len() as u32;
        let r = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(nw.as_ptr()),
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        let _ = unsafe { RegCloseKey(h) };
        if r.is_ok() && ty == REG_DWORD && len >= 4 {
            Some(u32::from_le_bytes(data))
        } else {
            None
        }
    }

    fn set_dword(&self, subkey: &str, name: &str, val: u32) -> Result<(), String> {
        self.set_bytes(
            subkey,
            Some(name),
            windows::Win32::System::Registry::REG_DWORD,
            &val.to_le_bytes(),
        )
    }

    fn set_string(&self, subkey: &str, name: &str, val: &str) -> Result<(), String> {
        let mut bytes = Vec::new();
        for u in val.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        self.set_bytes(
            subkey,
            Some(name),
            windows::Win32::System::Registry::REG_SZ,
            &bytes,
        )
    }

    fn delete_key(&self, subkey: &str) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
        use windows::Win32::System::Registry::{RegCloseKey, RegDeleteTreeW};
        let root = self.root();
        if root.is_invalid() {
            return Err(format!("打开离线 hive 根失败：{}", self.sub));
        }
        let sk = wide(subkey);
        let r = unsafe { RegDeleteTreeW(root, PCWSTR(sk.as_ptr())) };
        let _ = unsafe { RegCloseKey(root) };
        if r.is_ok() || r == ERROR_FILE_NOT_FOUND || r == ERROR_PATH_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("删除离线注册表键失败：{subkey}（错误 {}）", r.0))
        }
    }

    fn delete_value(&self, subkey: &str, name: Option<&str>) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, KEY_ALL_ACCESS,
        };
        let root = self.root();
        if root.is_invalid() {
            return Err(format!("打开离线 hive 根失败：{}", self.sub));
        }
        let sk = wide(subkey);
        let mut h = windows::Win32::System::Registry::HKEY::default();
        let r = unsafe { RegOpenKeyExW(root, PCWSTR(sk.as_ptr()), 0, KEY_ALL_ACCESS, &mut h) };
        let _ = unsafe { RegCloseKey(root) };
        if r == ERROR_FILE_NOT_FOUND || r == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        if r.is_err() {
            return Err(format!("打开离线注册表键失败：{subkey}（错误 {}）", r.0));
        }
        let nw = name.map(wide);
        let r = unsafe {
            RegDeleteValueW(
                h,
                nw.as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
            )
        };
        let _ = unsafe { RegCloseKey(h) };
        if r.is_ok() || r == ERROR_FILE_NOT_FOUND || r == ERROR_PATH_NOT_FOUND {
            Ok(())
        } else {
            Err(format!(
                "删除离线注册表值失败：{subkey}\\{}（错误 {}）",
                name.unwrap_or("@"),
                r.0
            ))
        }
    }
}

#[cfg(windows)]
impl Drop for Hive {
    fn drop(&mut self) {
        if self.loaded {
            use windows::core::PCWSTR;
            use windows::Win32::System::Registry::{RegUnLoadKeyW, HKEY_LOCAL_MACHINE};
            let sw = wide(&self.sub);
            let _ = unsafe { RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(sw.as_ptr())) };
        }
    }
}

// ---------------------------------------------------------------- 阶段拷贝

/// 把用户选择的 .reg / 钩子命令文件复制到存储分区 payload，并改写任务里的路径，
/// 保证目标盘格式化后 / PE 重启后仍可读取。
fn staged_relative(src: &str) -> Option<String> {
    let low = src.to_ascii_lowercase();
    let pos = low.find("\\palingenesis\\payload\\")?;
    let root_ok = pos == 0 || (pos == 2 && low.as_bytes().get(1) == Some(&b':'));
    if !root_ok {
        return None;
    }
    Some(src[pos..].to_string())
}

pub fn resolve_store_path(store: char, src: &str) -> String {
    let s = src.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(rel) = staged_relative(s) {
        if s.starts_with('\\') && !s.starts_with("\\\\") {
            return format!("{store}:{rel}");
        }
        if Path::new(s).is_file() {
            return s.to_string();
        }
        return format!("{store}:{rel}");
    }
    s.to_string()
}

/// 最终应用阶段解析任务里的一条 .reg 路径：空白条目忽略（与 stage_assets 一致）；
/// 非空条目必须解析到实际存在的文件，缺失返回带路径的 Err，绝不静默跳过。
#[cfg(windows)]
fn reg_file_for_apply(store: char, recorded: &str) -> Result<Option<String>, String> {
    let raw = recorded.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let p = resolve_store_path(store, raw);
    if p.trim().is_empty() {
        return Ok(None);
    }
    if Path::new(&p).is_file() {
        Ok(Some(p))
    } else {
        Err(format!(".reg：找不到注册表文件 {p}（任务记录：{raw}）"))
    }
}

// ---------------------------------------------------------------- P2-02 凭据最小化

/// 登录密码的跨重启暂存位置（相对存储分区根）。固定名便于 PE 在不知道随机名的前提下找到；
/// 文件内容只在桌面准备结束前存在并尽量限制 ACL，PE 应用前读取后立刻删除。
pub const SECRET_FILE_REL: &str = "\\Palingenesis\\payload\\pal-login.secret";

fn secret_file_path(store: char) -> String {
    format!("{store}:{SECRET_FILE_REL}")
}

/// 将文件 DACL 收紧为 SYSTEM + Administrators 完全控制（保护 DACL，不继承）。
/// 存储分区若是 FAT/exFAT 等不支持 ACL 的文件系统会失败；调用方决定是告警还是继续。
#[cfg(windows)]
fn restrict_file_acl(path: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            sd: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn SetFileSecurityW(file: *const u16, info: u32, sd: *const c_void) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }
    const SDDL_REVISION_1: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    // D:P = 受保护 DACL（不继承）；SY = LocalSystem，BA = Builtin Administrators，
    // OW = Owner Rights（创建者本人），保证非提权测试/当前管理员进程也能读写自己的文件。
    let sddl: Vec<u16> = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;OW)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut sd: *mut c_void = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(format!(
                "构造受限 ACL 失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        let ok = SetFileSecurityW(file.as_ptr(), DACL_SECURITY_INFORMATION, sd);
        let err = std::io::Error::last_os_error();
        LocalFree(sd);
        if ok == 0 {
            return Err(format!("设置受限 ACL 失败：{err}"));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn restrict_file_acl(_path: &Path) -> Result<(), String> {
    Err("非 Windows 环境不设置 ACL".into())
}

/// 尝试收紧敏感文件 ACL；失败时只告警不阻断安装（exFAT 等存储分区无 ACL）。
pub fn harden_file_acl(path: &str) -> bool {
    match restrict_file_acl(Path::new(path)) {
        Ok(()) => true,
        Err(e) => {
            crate::log::warn(
                "options",
                &format!("无法收紧 {path} 的 ACL（{e}），按无 ACL 继续"),
            );
            false
        }
    }
}

/// 把密码写入指定文件（独占创建；空文件创建后先收紧 ACL 再写内容）。
/// 返回 ACL 是否成功设置。供测试与实际暂存共用。
fn seal_password_at(path: &Path, password: &str) -> Result<bool, String> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("创建凭据暂存目录失败：{e}"))?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("清理旧的凭据暂存文件失败：{e}")),
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("创建凭据暂存文件失败：{e}"))?;
    let acl_ok = match restrict_file_acl(path) {
        Ok(()) => true,
        Err(e) => {
            crate::log::warn(
                "options",
                &format!("无法收紧凭据暂存文件 ACL（{e}），按无 ACL 继续"),
            );
            false
        }
    };
    let w = f.write_all(password.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = w {
        let _ = std::fs::remove_file(path);
        return Err(format!("写凭据暂存文件失败：{e}"));
    }
    Ok(acl_ok)
}

/// P2-02：桌面侧在写 task.json 之前把密码移出 Task（task.json 不再含密码），
/// 只暂存到受限 ACL 的独立文件。PE 在真正应用高级选项前通过 take_staged_password 取回并删除。
/// 用户名空时密码不会被使用，直接清空；旧暂存文件一并删除。
pub fn seal_install_password(store: char, opt: &mut InstallOptions) -> Result<(), String> {
    if opt.effective_username().is_empty() || opt.password.is_empty() {
        opt.password.clear();
        cleanup_password_secret(store);
        return Ok(());
    }
    let path = secret_file_path(store);
    let acl_ok = seal_password_at(Path::new(&path), &opt.password)?;
    opt.password.clear();
    if !acl_ok {
        cleanup_password_secret(store);
        return Err(
            "存储分区不支持 ACL，无法安全暂存自动登录密码；请关闭自动登录或改用 NTFS 分区".into(),
        );
    }
    Ok(())
}

/// 读取并消费（删除）暂存密码；文件不存在返回 Ok(None)。
fn take_staged_password_at(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("读取凭据暂存文件失败：{e}"))?;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "删除凭据暂存文件失败（密码仍留在盘上，已中止）：{e}"
            ))
        }
    }
    let pw = String::from_utf8(bytes).map_err(|_| "凭据暂存文件内容不是合法 UTF-8".to_string())?;
    Ok((!pw.is_empty()).then_some(pw))
}

/// 只读取桌面侧暂存的密码（不删除，仅供日志脱敏等只读用途）；文件不存在返回 None。
pub fn peek_staged_password(store: char) -> Option<String> {
    let bytes = std::fs::read(secret_file_path(store)).ok()?;
    let pw = String::from_utf8(bytes).ok()?;
    (!pw.is_empty()).then_some(pw)
}

/// 读取并删除桌面侧暂存的密码（PE 应用前调用一次）；没有暂存文件返回 None。
fn take_staged_password(store: char) -> Result<Option<String>, String> {
    let path = secret_file_path(store);
    take_staged_password_at(Path::new(&path))
}

/// 删除某个存储分区上的凭据暂存文件（幂等）。
pub fn cleanup_password_secret(store: char) {
    let path = secret_file_path(store);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            crate::log::warn("options", &format!("检查凭据暂存文件 {path} 失败：{e}"));
            return;
        }
        Ok(_) => {}
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => crate::log::warn("options", &format!("删除凭据暂存文件 {path} 失败：{e}")),
    }
}

/// 失败/取消/PE 退出后的兜底清理：扫描 C..Z 上可能残留的凭据暂存文件（幂等）。
pub fn cleanup_password_secrets() {
    for c in 'C'..='Z' {
        cleanup_password_secret(c);
    }
}

/// 把日志/错误文本里出现的密码（原文与 XML 转义形式）替换为占位符。
fn redact_password_text(text: &str, password: &str) -> String {
    if password.is_empty() {
        return text.to_string();
    }
    let escaped = xml_escape(password);
    let out = crate::redact_secret(text, password);
    if escaped == password {
        out
    } else {
        crate::redact_secret(&out, &escaped)
    }
}

/// 失败回滚：清除本次写入离线 SOFTWARE hive 的自动登录密码/开关。
/// 重新加载同一 hive 不会覆盖已有备份（backup_hive_once 不覆盖已存在的合法备份）。
fn clear_autologon_registry(target: char, backup: &RegBackupPlan<'_>, log: &mut dyn FnMut(&str)) {
    let base = "Microsoft\\Windows NT\\CurrentVersion\\Winlogon";
    match Hive::load(
        target,
        "Windows\\System32\\config\\SOFTWARE",
        "PalOptSoftware",
        backup,
        log,
    ) {
        Ok(h) => {
            let a = h.set_string(base, "AutoAdminLogon", "0");
            let b = h.delete_value(base, Some("DefaultPassword"));
            if a.is_ok() && b.is_ok() {
                log("失败回滚：已清理离线自动登录密码");
            } else {
                log("失败回滚：清理离线自动登录密码不完整，请检查目标系统注册表");
            }
        }
        Err(e) => log(&format!("失败回滚：无法清理离线自动登录密码：{e}")),
    }
}

pub fn stage_assets(
    store: char,
    task: &mut crate::deploy::Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let root = format!("{store}:\\Palingenesis\\payload");
    let mut n = 0usize;
    for (i, p) in task.install.reg_files.iter_mut().enumerate() {
        let src = p.trim().to_string();
        if src.is_empty() {
            continue;
        }
        if let Some(rel) = staged_relative(&src) {
            // 已暂存路径（stage_assets 重试）也要确认文件真的在存储分区上：
            // 最终应用阶段曾因 is_file() 判断把缺失文件静默跳过。
            let staged = format!("{store}:{rel}");
            if !Path::new(&staged).is_file() {
                return Err(format!(
                    "找不到已暂存的注册表文件：{staged}（任务记录：{src}）"
                ));
            }
            *p = rel;
            continue;
        }
        if !Path::new(&src).is_file() {
            return Err(format!("找不到注册表文件：{src}"));
        }
        let name = Path::new(&src)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.reg");
        let rel = format!("\\Palingenesis\\payload\\reg\\{i:02}_{name}");
        let dst = format!("{store}:{rel}");
        if let Some(d) = Path::new(&dst).parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&src, &dst).map_err(|e| format!("复制 {src} 失败：{e}"))?;
        log(&format!("暂存 .reg：{src} → {dst}"));
        *p = rel;
        n += 1;
    }
    for (id, slot) in [
        (1u8, &mut task.install.hook_after_apply),
        (2, &mut task.install.hook_setup),
        (3, &mut task.install.hook_first_logon),
    ] {
        let Some(h) = slot.as_mut() else { continue };
        let src = h.cmd.trim().to_string();
        if src.is_empty() {
            continue;
        }
        if let Some(rel) = staged_relative(&src) {
            h.cmd = rel;
            continue;
        }
        if !Path::new(&src).is_file() {
            return Err(format!("找不到钩子文件：{src}"));
        }
        let name = Path::new(&src)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("hook.cmd");
        let rel = format!("\\Palingenesis\\payload\\hooks\\f{id}_{name}");
        let dst = format!("{store}:{rel}");
        if let Some(d) = Path::new(&dst).parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&src, &dst).map_err(|e| format!("复制钩子 {src} 失败：{e}"))?;
        log(&format!("暂存 F{id} 钩子：{src} → {dst}"));
        h.cmd = rel;
        n += 1;
    }
    if n > 0 {
        log(&format!("已暂存 {n} 个高级选项文件到 {root}"));
    }
    // 备份目录在桌面准备阶段只解析一次：
    // 默认/存储分区内的目录记成相对路径，PE 里盘符变化也能跟着存储分区走；
    // 落在目标分区或会被「清空其他磁盘」清掉的目录，自动退回存储分区默认目录。
    if !task.install.is_empty() && !task.install.reg_backup_resolved {
        let target_letter = task.target_vol.trim().chars().next();
        let res = resolve_reg_backup_dir(
            store,
            target_letter,
            &task.install.reg_backup_dir,
            task.install.clear_other_disks,
        );
        if let Some(note) = &res.note {
            log(note);
        }
        if let Some(rel) = res.store_rel {
            task.install.reg_backup_store_rel = rel;
        } else {
            task.install.reg_backup_store_rel.clear();
            task.install.reg_backup_dir = res.absolute.clone();
        }
        task.install.reg_backup_resolved = true;
        log(&format!("注册表备份位置：{}", res.absolute));
    }
    Ok(())
}

// ---------------------------------------------------------------- unattend / hive 应用

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_unattend(target_arch: &str, opt: &InstallOptions) -> Option<String> {
    if !opt.unattended {
        return None;
    }
    build_unattend_winntsetup(target_arch, opt)
}

/// 无人值守应答文件：对齐 WinNTSetup 5.4.2 的 Win7-11-Select.xml。
///
/// 关键点：
/// - 统一用 UserAccounts/LocalAccounts 建账户，Administrator 也走同一条路；
/// - AutoLogon 固定 LogonCount=1；
/// - OOBE 用 SkipMachineOOBE / SkipUserOOBE；
/// - 不复刻 WinNTSetup 的 PreventDeviceEncryption（属于我们独立的“关闭 BitLocker 自动加密”选项）。
fn build_unattend_winntsetup(target_arch: &str, opt: &InstallOptions) -> Option<String> {
    let effective_user = opt.effective_username();
    let user = xml_escape(effective_user);
    let pw = xml_escape(&opt.password);
    let mut specialize = String::new();
    if !opt.computer_name.trim().is_empty() {
        specialize.push_str(&format!(
            "      <ComputerName>{}</ComputerName>\n",
            xml_escape(opt.computer_name.trim())
        ));
    }
    let auto_pw = if opt.password.is_empty() {
        "          <Value></Value>\n".to_string()
    } else {
        format!("          <Value>{pw}</Value>\n          <PlainText>true</PlainText>\n")
    };
    let mut oobe = String::new();
    oobe.push_str("      <UserAccounts>\n        <LocalAccounts>\n          <LocalAccount wcm:action=\"add\">\n");
    oobe.push_str(&format!(
        "            <Password>\n              <PlainText>true</PlainText>\n              <Value>{pw}</Value>\n            </Password>\n"
    ));
    oobe.push_str(&format!("            <Name>{user}</Name>\n"));
    oobe.push_str("            <Group>Administrators</Group>\n");
    oobe.push_str("          </LocalAccount>\n        </LocalAccounts>\n");
    if effective_user.eq_ignore_ascii_case("Administrator") && !opt.password.is_empty() {
        // 用户给 Administrator 设了密码时，让 AdministratorPassword 与 LocalAccount 一致；
        // 否则模板里的空 AdministratorPassword 可能把密码重置为空。
        oobe.push_str(&format!(
            "        <AdministratorPassword>\n          <Value>{pw}</Value>\n          <PlainText>true</PlainText>\n        </AdministratorPassword>\n"
        ));
    } else {
        oobe.push_str("        <AdministratorPassword>\n          <Value></Value>\n        </AdministratorPassword>\n");
    }
    oobe.push_str("      </UserAccounts>\n");
    oobe.push_str(&format!(
        "      <AutoLogon>\n        <Password>\n{auto_pw}        </Password>\n        <Enabled>true</Enabled>\n        <LogonCount>1</LogonCount>\n        <Username>{user}</Username>\n      </AutoLogon>\n"
    ));
    oobe.push_str(concat!(
        "      <OOBE>\n",
        "        <NetworkLocation>Home</NetworkLocation>\n",
        "        <HideEULAPage>true</HideEULAPage>\n",
        "        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n",
        "        <SkipMachineOOBE>true</SkipMachineOOBE>\n",
        "        <SkipUserOOBE>true</SkipUserOOBE>\n",
        "      </OOBE>\n"
    ));
    let winlogon = r#"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon"#;
    let mut cmds: Vec<(String, String)> = Vec::new();
    // 固定顺序：SetupComplete 执行 F2 → 自动登录 → FirstLogonCommands/RunOnce 执行 F3
    // → 首次登录最后执行自动登录清理（F3 必须排在清理命令之前）。
    if let Some(h) = opt.hook_first_logon.as_ref().filter(|h| !h.is_empty()) {
        let wrapper = f3_wrapper_name(h);
        cmds.push((
            "执行 F3 首次登录命令".into(),
            format!(
                r#"cmd.exe /c if exist "%SystemDrive%\Windows\Setup\Scripts\Palingenesis\{wrapper}" call "%SystemDrive%\Windows\Setup\Scripts\Palingenesis\{wrapper}""#
            ),
        ));
    }
    cmds.extend([
        ("关闭密码过期".into(), "net accounts /maxpwage:unlimited".into()),
        (
            "清除自动登录".into(),
            format!(r#"cmd.exe /c reg add "{winlogon}" /v AutoAdminLogon /t REG_SZ /d 0 /f"#),
        ),
        (
            "清除自动登录密码".into(),
            format!(r#"cmd.exe /c reg delete "{winlogon}" /v DefaultPassword /f"#),
        ),
        (
            "清除自动登录计数".into(),
            format!(r#"cmd.exe /c reg add "{winlogon}" /v AutoLogonCount /t REG_DWORD /d 0 /f"#),
        ),
        (
            "清除无人值守文件（含明文密码）".into(),
            r#"cmd.exe /c del /f /q "%SystemDrive%\Windows\Panther\unattend.xml" "%SystemDrive%\Windows\Panther\unattend.xml.palingenesis-bak" "%SystemDrive%\Windows\Panther\Unattend\Unattend.xml" >nul 2>&1"#.into(),
        ),
        (
            "记录无人值守完成".into(),
            r#"cmd.exe /c if not exist "%SystemDrive%\Palingenesis" mkdir "%SystemDrive%\Palingenesis" & echo ok %DATE% %TIME% > "%SystemDrive%\Palingenesis\unattended-ok.txt""#.into(),
        ),
    ]);
    oobe.push_str(&first_logon_commands(&cmds));
    let arch = arch_name(target_arch);
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n");
    xml.push_str("  <settings pass=\"specialize\">\n");
    if !specialize.is_empty() {
        xml.push_str(&format!(
            "    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n{specialize}    </component>\n"
        ));
    }
    xml.push_str(&postboot_bootstrap_component(arch));
    xml.push_str("  </settings>\n");
    xml.push_str(&format!(
        "  <settings pass=\"oobeSystem\">\n    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n{oobe}    </component>\n  </settings>\n"
    ));
    xml.push_str("</unattend>\n");
    Some(xml)
}

fn arch_name(target_arch: &str) -> &'static str {
    match target_arch.to_ascii_lowercase().as_str() {
        "x86" => "x86",
        "arm" => "arm",
        "arm64" => "arm64",
        _ => "amd64",
    }
}

/// 标记：unattend.xml 里已经写入过 Palingenesis SYSTEM 收尾引导入口。
pub const POSTBOOT_UNATTEND_MARKER: &str = "PALINGENESIS-POSTBOOT-BOOTSTRAP";

/// specialize 阶段以 SYSTEM 身份运行的引导命令：调用 bootstrap.cmd 注册并触发收尾任务。
fn postboot_run_synchronous_command(order: u32) -> String {
    format!(
        "            <RunSynchronousCommand wcm:action=\"add\">\n              <Order>{order}</Order>\n              <Path>cmd.exe /c if exist \"{bootstrap}\" call \"{bootstrap}\"</Path>\n              <Description>Palingenesis postboot SYSTEM worker bootstrap</Description>\n            </RunSynchronousCommand>\n",
        bootstrap = crate::postboot::BOOTSTRAP_CMD,
    )
}

/// Microsoft-Windows-Deployment 的 specialize/RunSynchronous 组件；
/// 不依赖 SetupComplete.cmd（OEM key 会被 Windows 跳过），也不改变 OOBE/账户行为。
pub fn postboot_bootstrap_component(arch: &str) -> String {
    format!(
        "    <!-- {marker} -->\n    <component name=\"Microsoft-Windows-Deployment\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n      <RunSynchronous>\n{cmd}      </RunSynchronous>\n    </component>\n",
        marker = POSTBOOT_UNATTEND_MARKER,
        arch = arch,
        cmd = postboot_run_synchronous_command(1),
    )
}

fn find_specialize_settings_range(xml: &str) -> Option<(usize, usize, usize)> {
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<settings") {
        let start = pos + rel;
        let gt = start + xml[start..].find('>')?;
        let tag = &xml[start..=gt];
        if tag.contains("pass=\"specialize\"") || tag.contains("pass='specialize'") {
            let close = gt + xml[gt..].find("</settings>")?;
            return Some((start, gt, close));
        }
        pos = gt + 1;
    }
    None
}

fn max_orders_in(xml: &str) -> u32 {
    let mut max = 0u32;
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<Order>") {
        let start = pos + rel + "<Order>".len();
        let Some(end_rel) = xml[start..].find("</Order>") else {
            break;
        };
        if let Ok(n) = xml[start..start + end_rel].trim().parse::<u32>() {
            max = max.max(n);
        }
        pos = start + end_rel + "</Order>".len();
    }
    max
}

/// 把 Palingenesis 的 SYSTEM 收尾入口合并进已有 unattend.xml（保留原内容与 OOBE 设置）。
fn merge_postboot_component(xml: &str, component: &str) -> Result<String, String> {
    if !xml.contains("</unattend>") {
        return Err("已有 unattend.xml 缺少 </unattend>，拒绝修改".into());
    }
    if let Some((_start, gt, close)) = find_specialize_settings_range(xml) {
        let content = &xml[gt + 1..close];
        let mut cpos = 0usize;
        let mut deployment: Option<(usize, usize)> = None;
        while let Some(rel) = content[cpos..].find("<component") {
            let cs = cpos + rel;
            let Some(gt_rel) = content[cs..].find('>') else {
                break;
            };
            let cgt = cs + gt_rel;
            let tag = &content[cs..=cgt];
            if tag.contains("name=\"Microsoft-Windows-Deployment\"")
                || tag.contains("name='Microsoft-Windows-Deployment'")
            {
                if let Some(close_rel) = content[cgt..].find("</component>") {
                    deployment = Some((cs, cgt + close_rel));
                }
                break;
            }
            cpos = cgt + 1;
        }
        if let Some((cs_rel, close_rel)) = deployment {
            let comp_start = gt + 1 + cs_rel;
            let comp_end = gt + 1 + close_rel;
            let comp = &xml[comp_start..comp_end];
            let insert_at;
            let insertion;
            if let Some(rs_open_rel) = comp.find("<RunSynchronous>") {
                let rs_close_rel = rs_open_rel
                    + comp[rs_open_rel..]
                        .find("</RunSynchronous>")
                        .ok_or_else(|| "已有 Microsoft-Windows-Deployment/RunSynchronous 未闭合".to_string())?;
                let order = max_orders_in(&comp[rs_open_rel..rs_close_rel]).saturating_add(1);
                insert_at = comp_start + rs_close_rel;
                insertion = format!(
                    "            <!-- {marker} -->\n{cmd}",
                    marker = POSTBOOT_UNATTEND_MARKER,
                    cmd = postboot_run_synchronous_command(order),
                );
            } else {
                insert_at = comp_end;
                insertion = format!(
                    "      <!-- {marker} -->\n      <RunSynchronous>\n{cmd}      </RunSynchronous>\n",
                    marker = POSTBOOT_UNATTEND_MARKER,
                    cmd = postboot_run_synchronous_command(1),
                );
            }
            let mut out = String::with_capacity(xml.len() + insertion.len());
            out.push_str(&xml[..insert_at]);
            out.push_str(&insertion);
            out.push_str(&xml[insert_at..]);
            return Ok(out);
        }
        let mut out = String::with_capacity(xml.len() + component.len());
        out.push_str(&xml[..close]);
        out.push_str(component);
        out.push_str(&xml[close..]);
        return Ok(out);
    }
    let close = xml
        .find("</unattend>")
        .ok_or_else(|| "已有 unattend.xml 缺少 </unattend>，拒绝修改".to_string())?;
    let block = format!("  <settings pass=\"specialize\">\n{component}  </settings>\n");
    let mut out = String::with_capacity(xml.len() + block.len());
    out.push_str(&xml[..close]);
    out.push_str(&block);
    out.push_str(&xml[close..]);
    Ok(out)
}

/// 确保目标系统的 unattend.xml 在 specialize 阶段以 SYSTEM 调用 bootstrap.cmd：
/// - 不存在：写入只含该 specialize 组件的最简 unattend.xml，OOBE 行为保持原样；
/// - 已存在（例如无人值守生成的完整 unattend）：合并进去，保留已有设置；
/// - 已包含标记：幂等返回 Ok(false)。
///
/// 返回值表示本次是否写入/修改了文件。
pub fn ensure_postboot_unattend(
    target_root: &Path,
    target_arch: &str,
    log: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    let path = target_root
        .join("Windows")
        .join("Panther")
        .join("unattend.xml");
    let arch = arch_name(target_arch);
    let component = postboot_bootstrap_component(arch);
    match std::fs::read_to_string(&path) {
        Ok(existing) => {
            if existing.contains(POSTBOOT_UNATTEND_MARKER) {
                return Ok(false);
            }
            let merged = merge_postboot_component(&existing, &component)?;
            let bak = path.with_file_name("unattend.xml.palingenesis-bak");
            if !bak.exists() {
                let _ = std::fs::copy(&path, &bak);
            }
            std::fs::write(&path, merged.as_bytes())
                .map_err(|e| format!("合并写入 {} 失败：{e}", path.display()))?;
            log(&format!(
                "SYSTEM 收尾入口已合并进已有 unattend.xml（specialize/RunSynchronous）：{}",
                path.display()
            ));
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
            }
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n  <settings pass=\"specialize\">\n{component}  </settings>\n</unattend>\n"
            );
            std::fs::write(&path, xml.as_bytes())
                .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
            log(&format!(
                "SYSTEM 收尾入口已写入最小 unattend.xml（specialize/RunSynchronous，不改变 OOBE）：{}",
                path.display()
            ));
            Ok(true)
        }
        Err(e) => Err(format!("读取 {} 失败：{e}", path.display())),
    }
}

/// F3 统一包装脚本文件名（setup_hook_f3 与 unattend FirstLogonCommands 共用同一命名）。
fn f3_wrapper_name(h: &HookCmd) -> String {
    let resolved = h.cmd.trim();
    let name = Path::new(resolved)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("first-logon.cmd");
    format!("f3_{name}.run.cmd")
}

/// F3 包装脚本正文：执行命令并把输出与真实退出码标记写入用户日志文件。
fn f3_wrapper_body(inner: &str) -> String {
    format!(
        "@echo off\r\n{} >> \"%LOCALAPPDATA%\\Palingenesis-first-logon.log\" 2>&1\r\necho [PalingenesisExitCode=%errorlevel%] >> \"%LOCALAPPDATA%\\Palingenesis-first-logon.log\"\r\n",
        inner
    )
}

fn first_logon_commands(cmds: &[(String, String)]) -> String {
    let mut out = String::new();
    for (i, (desc, cmd)) in cmds.iter().enumerate() {
        out.push_str(&format!(
            "        <SynchronousCommand wcm:action=\"add\">\n          <Order>{}</Order>\n          <CommandLine>{}</CommandLine>\n          <Description>{}</Description>\n        </SynchronousCommand>\n",
            i + 1,
            xml_escape(cmd),
            xml_escape(desc)
        ));
    }
    format!("      <FirstLogonCommands>\n{out}      </FirstLogonCommands>\n")
}

/// P2-02：本次写入的 unattend 若在后续步骤失败，离开函数时删除（不让含明文密码的文件留到重试之后）；
/// 原文件存在时先有 `.palingenesis-bak` 备份，失败则恢复原文件。成功则解除守卫，交给 Windows Setup
/// 消费并由 FirstLogonCommands 在首次登录后清理（含备份）。
struct UnattendWriteGuard {
    path: Option<String>,
    backup: Option<String>,
    armed: bool,
}

impl UnattendWriteGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for UnattendWriteGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(p) = &self.path else { return };
        if let Some(b) = &self.backup {
            // 恢复原文件；成功后删掉备份，避免多留一份副本。恢复失败时保留备份供排查。
            if std::fs::copy(b, p).is_ok() {
                let _ = std::fs::remove_file(b);
            }
        } else {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn apply_unattend_and_basic(
    target: char,
    task: &crate::deploy::Task,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<UnattendWriteGuard, String> {
    let opt = &task.install;
    validate_computer_name(&opt.computer_name)?;
    validate_username(&opt.username)?;
    if opt.unattended {
        let name = opt.computer_name.trim();
        crate::log::info(
            "unattended",
            &format!(
                "应用无人值守（WinNTSetup 模板）：账户={}，一次性自动登录，计算机名={}，OOBE 跳过",
                opt.effective_username(),
                if name.is_empty() {
                    "Windows 默认"
                } else {
                    name
                },
            ),
        );
    }
    let mut unattend_guard = UnattendWriteGuard {
        path: None,
        backup: None,
        armed: false,
    };
    if let Some(xml) = build_unattend(&task.target_arch, opt) {
        let dir = format!("{target}:\\Windows\\Panther");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = format!("{dir}\\unattend.xml");
        let mut backup = None;
        if Path::new(&path).exists() {
            let bak = format!("{path}.palingenesis-bak");
            if std::fs::copy(&path, &bak).is_ok() {
                backup = Some(bak);
            }
        }
        std::fs::write(&path, xml.as_bytes()).map_err(|e| format!("写 unattend.xml 失败：{e}"))?;
        unattend_guard = UnattendWriteGuard {
            path: Some(path.clone()),
            backup,
            armed: true,
        };
        log(&format!("已写入 {path}"));
    }
    if opt.unattended {
        // 首次设置失败时留一个可识别的失败标记，便于桌面端下次启动展示原因。
        let scripts = format!("{target}:\\Windows\\Setup\\Scripts");
        std::fs::create_dir_all(&scripts).map_err(|e| e.to_string())?;
        let err_handler = format!("{scripts}\\ErrorHandler.cmd");
        if !Path::new(&err_handler).exists() {
            let body = concat!(
                "@echo off\r\n",
                "setlocal\r\n",
                "if not exist \"%SystemDrive%\\Palingenesis\" mkdir \"%SystemDrive%\\Palingenesis\" >nul 2>&1\r\n",
                "> \"%SystemDrive%\\Palingenesis\\unattended-fail.txt\" echo Windows Setup ErrorHandler triggered. Check %SystemDrive%\\Windows\\Panther\\setuperr.log\r\n",
                "endlocal\r\n",
            );
            std::fs::write(&err_handler, body.as_bytes())
                .map_err(|e| format!("写 ErrorHandler.cmd 失败：{e}"))?;
            log(&format!("无人值守失败标记 → {err_handler}"));
        }
    }
    // A1：同时写离线 SYSTEM hive，保证即使用 unattend 合并场景也能落盘
    if !opt.computer_name.trim().is_empty() {
        let name = opt.computer_name.trim();
        let h = Hive::load(
            target,
            "Windows\\System32\\config\\SYSTEM",
            "PalOptSystem",
            backup,
            log,
        )?;
        h.set_string("Control\\ComputerName\\ComputerName", "ComputerName", name)?;
        h.set_string(
            "Control\\ComputerName\\ActiveComputerName",
            "ComputerName",
            name,
        )?;
        h.set_string("Services\\Tcpip\\Parameters", "Hostname", name)?;
        h.set_string("Services\\Tcpip\\Parameters", "NV Hostname", name)?;
        log(&format!("离线计算机名 → {name}"));
    }
    let login_user = opt.effective_username().to_string();
    if opt.unattended && !login_user.is_empty() {
        // 写入中途失败（例如 Default hive 加载/写 RunOnce 失败）也要回滚已写的明文 DefaultPassword。
        let r = (|| -> Result<(), String> {
            let h = Hive::load(
                target,
                "Windows\\System32\\config\\SOFTWARE",
                "PalOptSoftware",
                backup,
                log,
            )?;
            let base = "Microsoft\\Windows NT\\CurrentVersion\\Winlogon";
            h.set_string(base, "AutoAdminLogon", "1")?;
            h.set_string(base, "DefaultUserName", &login_user)?;
            h.set_string(base, "DefaultPassword", &opt.password)?;
            log(&format!("离线自动登录 → {login_user}"));
            // 首次登录后清除自动登录与明文密码，避免长期留在注册表里。
            let scripts = format!("{target}:\\Windows\\Setup\\Scripts\\Palingenesis");
            std::fs::create_dir_all(&scripts).map_err(|e| e.to_string())?;
            let cleanup = format!("{scripts}\\clear-autologon.cmd");
            let body = concat!(
            "@echo off\r\n",
            "reg add \"HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\" /v AutoAdminLogon /t REG_SZ /d 0 /f >nul 2>&1\r\n",
            "reg delete \"HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\" /v DefaultPassword /f >nul 2>&1\r\n",
            "del /f /q \"%SystemDrive%\\Windows\\Panther\\unattend.xml\" \"%SystemDrive%\\Windows\\Panther\\unattend.xml.palingenesis-bak\" \"%SystemDrive%\\Windows\\Panther\\Unattend\\Unattend.xml\" >nul 2>&1\r\n",
        );
            std::fs::write(&cleanup, body.as_bytes())
                .map_err(|e| format!("写自动登录清理脚本失败：{e}"))?;
            // 自动登录清理排在 F3 之后（FirstLogonCommands 里 F3 已排在最前；收尾器
            // AutoLogonClean 任务也在 F3 之后执行），不再单独登记会乱序的 RunOnce 项。
            Ok(())
        })();
        if let Err(e) = r {
            clear_autologon_registry(target, backup, log);
            return Err(e);
        }
    }
    // 交给外层 apply_offline_loaded：只有整个高级选项应用成功才 disarm；
    // 后续 .reg / 钩子失败时由 Drop 删除/恢复 unattend。
    Ok(unattend_guard)
}

/// 读取离线 SYSTEM hive 的 `Select\Current` 后换算活动 ControlSet 名称。
fn control_set_name(current: Option<u32>) -> String {
    match current {
        Some(n) if (1..=999).contains(&n) => format!("ControlSet{n:03}"),
        _ => "ControlSet001".to_string(),
    }
}

// ---------------------------------------------------------------- .reg 解析与导入

#[cfg(windows)]
#[derive(Clone)]
enum RegOp {
    DeleteKey(String),
    DeleteValue {
        key: String,
        name: Option<String>,
    },
    Set {
        key: String,
        name: Option<String>,
        ty: windows::Win32::System::Registry::REG_VALUE_TYPE,
        data: Vec<u8>,
    },
}

#[cfg(windows)]
fn reg_subkey(p: &str, prefix: &str) -> Option<String> {
    if p.eq_ignore_ascii_case(prefix) {
        return Some(String::new());
    }
    if p.len() > prefix.len()
        && p.is_char_boundary(prefix.len())
        && p[..prefix.len()].eq_ignore_ascii_case(prefix)
        && p.as_bytes()[prefix.len()] == b'\\'
    {
        return Some(p[prefix.len() + 1..].to_string());
    }
    None
}

#[cfg(windows)]
fn map_reg_path(path: &str) -> Option<(&'static str, String)> {
    let p = path.trim().trim_start_matches('\\');
    if let Some(k) =
        reg_subkey(p, "HKEY_LOCAL_MACHINE\\SOFTWARE").or_else(|| reg_subkey(p, "HKLM\\SOFTWARE"))
    {
        return Some(("SOFTWARE", k));
    }
    if let Some(k) =
        reg_subkey(p, "HKEY_LOCAL_MACHINE\\SYSTEM").or_else(|| reg_subkey(p, "HKLM\\SYSTEM"))
    {
        return Some(("SYSTEM", k));
    }
    if let Some(k) = reg_subkey(p, "HKEY_CURRENT_USER").or_else(|| reg_subkey(p, "HKCU")) {
        return Some(("DEFAULT_USER", k));
    }
    if let Some(k) = reg_subkey(p, "HKEY_CLASSES_ROOT").or_else(|| reg_subkey(p, "HKCR")) {
        return Some((
            "SOFTWARE",
            if k.is_empty() {
                "Classes".to_string()
            } else {
                format!("Classes\\{k}")
            },
        ));
    }
    if let Some(k) =
        reg_subkey(p, "HKEY_USERS\\.DEFAULT").or_else(|| reg_subkey(p, "HKU\\.DEFAULT"))
    {
        return Some(("DEFAULT", k));
    }
    None
}

#[cfg(windows)]
fn decode_reg_text(bytes: &[u8]) -> String {
    let mut s = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u)
    } else if bytes.len() > 4
        && bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count() * 4 > bytes.len()
    {
        let u: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(b).to_string()
    };
    if s.starts_with('\u{feff}') {
        s = s.trim_start_matches('\u{feff}').to_string();
    }
    s
}

/// 解析 .reg 引号内的转义：只处理 `\\` 与 `\"`，其余反斜杠原样保留。
#[cfg(windows)]
fn reg_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 拆出值名与右侧数据；值名里允许出现 `=`（例如 `"a=b"=dword:...`）。
#[cfg(windows)]
fn split_reg_assignment(line: &str) -> Option<(Option<String>, &str)> {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix('@') {
        let rest = rest.trim_start().strip_prefix('=')?;
        return Some((None, rest.trim()));
    }
    if line.starts_with('"') {
        let bytes = line.as_bytes();
        let mut i = 1usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'"' => {
                    let name = reg_unescape(&line[1..i]);
                    let rest = line[i + 1..].trim_start().strip_prefix('=')?;
                    return Some((Some(name), rest.trim()));
                }
                _ => i += 1,
            }
        }
        return None;
    }
    let eq = line.find('=')?;
    let name = line[..eq].trim();
    Some((Some(name.to_string()), line[eq + 1..].trim()))
}

#[cfg(windows)]
fn parse_hex_bytes(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim().trim_end_matches('\\');
    let mut out = Vec::new();
    if s.trim().is_empty() {
        return Ok(out);
    }
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match u8::from_str_radix(p, 16) {
            Ok(v) => out.push(v),
            Err(_) => return Err(format!("十六进制字节非法：{p}")),
        }
    }
    Ok(out)
}

/// `.reg` 解析结果：有效操作 + 被拒绝/跳过的条目（绝不静默丢弃）。
#[cfg(windows)]
#[derive(Default)]
struct RegParseReport {
    ops: BTreeMap<&'static str, Vec<RegOp>>,
    /// 不支持的根键/值类型、非法值、无法解析的行等（包含键/值位置）。
    rejected: Vec<String>,
}

#[cfg(windows)]
fn parse_reg_text_report(text: &str) -> RegParseReport {
    use windows::Win32::System::Registry::{
        REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_QWORD, REG_SZ,
    };
    let mut out = RegParseReport::default();
    let raw_lines: Vec<&str> = text.lines().collect();
    let mut logical: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < raw_lines.len() {
        let mut line = raw_lines[i].trim().to_string();
        if line.starts_with(';') || line.is_empty() {
            i += 1;
            continue;
        }
        while line.ends_with('\\') && i + 1 < raw_lines.len() {
            line.pop();
            i += 1;
            line.push_str(raw_lines[i].trim());
        }
        logical.push(line);
        i += 1;
    }
    let mut current: Option<(&'static str, String)> = None;
    for line in logical {
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1];
            if let Some(del) = inner.strip_prefix('-') {
                if let Some((hive, key)) = map_reg_path(del) {
                    out.ops.entry(hive).or_default().push(RegOp::DeleteKey(key));
                } else {
                    out.rejected.push(format!("跳过不支持的根键 [{inner}]"));
                }
                current = None;
            } else if let Some(m) = map_reg_path(inner) {
                current = Some(m);
            } else {
                out.rejected.push(format!("跳过不支持的根键 [{inner}]"));
                current = None;
            }
            continue;
        }
        let Some((hive, key)) = current.as_ref().map(|(h, k)| (*h, k)) else {
            continue;
        };
        let Some((name, rhs)) = split_reg_assignment(&line) else {
            out.rejected
                .push(format!("无法解析的行：{line}（{hive}\\{key}）"));
            continue;
        };
        let lhs = name.as_deref().unwrap_or("@").to_string();
        let at = format!("{hive}\\{key}\\{lhs}");
        if rhs == "-" {
            out.ops.entry(hive).or_default().push(RegOp::DeleteValue {
                key: key.clone(),
                name,
            });
            continue;
        }
        let rhs_low = rhs.to_ascii_lowercase();
        if rhs.starts_with('"') && rhs.ends_with('"') && rhs.len() >= 2 {
            let s = reg_unescape(&rhs[1..rhs.len() - 1]);
            let mut data = Vec::new();
            for u in s.encode_utf16().chain(std::iter::once(0)) {
                data.extend_from_slice(&u.to_le_bytes());
            }
            out.ops.entry(hive).or_default().push(RegOp::Set {
                key: key.clone(),
                name,
                ty: REG_SZ,
                data,
            });
        } else if rhs_low.starts_with("dword:") {
            match u32::from_str_radix(rhs[6..].trim(), 16) {
                Ok(val) => {
                    out.ops.entry(hive).or_default().push(RegOp::Set {
                        key: key.clone(),
                        name,
                        ty: REG_DWORD,
                        data: val.to_le_bytes().to_vec(),
                    });
                }
                Err(_) => out
                    .rejected
                    .push(format!("跳过非法 dword 值 {rhs}（{at}）")),
            }
        } else if rhs_low.starts_with("hex(2):") {
            match parse_hex_bytes(&rhs[7..]) {
                Ok(data) => out.ops.entry(hive).or_default().push(RegOp::Set {
                    key: key.clone(),
                    name,
                    ty: REG_EXPAND_SZ,
                    data,
                }),
                Err(e) => out
                    .rejected
                    .push(format!("跳过非法 hex(2) 值 {rhs}（{e}）（{at}）")),
            }
        } else if rhs_low.starts_with("hex(7):") {
            match parse_hex_bytes(&rhs[7..]) {
                Ok(data) => out.ops.entry(hive).or_default().push(RegOp::Set {
                    key: key.clone(),
                    name,
                    ty: REG_MULTI_SZ,
                    data,
                }),
                Err(e) => out
                    .rejected
                    .push(format!("跳过非法 hex(7) 值 {rhs}（{e}）（{at}）")),
            }
        } else if rhs_low.starts_with("hex(b):") {
            match parse_hex_bytes(&rhs[7..]) {
                Ok(data) if data.len() == 8 => out.ops.entry(hive).or_default().push(RegOp::Set {
                    key: key.clone(),
                    name,
                    ty: REG_QWORD,
                    data,
                }),
                Ok(_) => out
                    .rejected
                    .push(format!("跳过长度不是 8 的 hex(b) 值 {rhs}（{at}）")),
                Err(e) => out
                    .rejected
                    .push(format!("跳过非法 hex(b) 值 {rhs}（{e}）（{at}）")),
            }
        } else if rhs_low.starts_with("hex(4):") {
            match parse_hex_bytes(&rhs[7..]) {
                Ok(data) if data.len() == 4 => out.ops.entry(hive).or_default().push(RegOp::Set {
                    key: key.clone(),
                    name,
                    ty: REG_DWORD,
                    data,
                }),
                Ok(_) => out
                    .rejected
                    .push(format!("跳过长度不是 4 的 hex(4) 值 {rhs}（{at}）")),
                Err(e) => out
                    .rejected
                    .push(format!("跳过非法 hex(4) 值 {rhs}（{e}）（{at}）")),
            }
        } else if rhs_low.starts_with("hex:") {
            match parse_hex_bytes(&rhs[4..]) {
                Ok(data) => out.ops.entry(hive).or_default().push(RegOp::Set {
                    key: key.clone(),
                    name,
                    ty: REG_BINARY,
                    data,
                }),
                Err(e) => out
                    .rejected
                    .push(format!("跳过非法 hex 值 {rhs}（{e}）（{at}）")),
            }
        } else {
            out.rejected
                .push(format!("跳过无法识别的值 {lhs}={rhs}（{at}）"));
        }
    }
    out
}

/// 测试用的兼容入口：解析并把被拒绝条目写入日志（生产路径用 `parse_reg_text_report`）。
#[cfg(test)]
#[cfg(windows)]
fn parse_reg_text(text: &str, log: &mut dyn FnMut(&str)) -> BTreeMap<&'static str, Vec<RegOp>> {
    let report = parse_reg_text_report(text);
    for msg in &report.rejected {
        log(&format!(".reg：{msg}"));
    }
    report.ops
}

/// 逐个执行某一 hive 下的 `.reg` 操作。单条失败不静默：写日志并计入 `failed`，
/// 其余操作仍会执行；返回成功执行的条数。
#[cfg(windows)]
fn run_reg_ops(
    path: &str,
    hive_name: &str,
    list: Vec<RegOp>,
    failed: &mut Vec<String>,
    mut exec: impl FnMut(&RegOp) -> Result<(), String>,
    log: &mut dyn FnMut(&str),
) -> usize {
    let mut applied = 0usize;
    for op in &list {
        let (action, at) = match op {
            RegOp::DeleteKey(k) => ("删除键失败", format!("{hive_name}\\{k}")),
            RegOp::DeleteValue { key, name } => (
                "删除值失败",
                format!("{hive_name}\\{key}\\{}", name.as_deref().unwrap_or("@")),
            ),
            RegOp::Set { key, name, .. } => (
                "写入失败",
                format!("{hive_name}\\{key}\\{}", name.as_deref().unwrap_or("@")),
            ),
        };
        match exec(op) {
            Ok(()) => applied += 1,
            Err(e) => {
                let msg = format!("{action} {at}：{e}");
                log(&format!(".reg：{msg}（{path}）"));
                failed.push(msg);
            }
        }
    }
    applied
}

/// 一次 `.reg` 应用的结果计数：全部成功才 Ok；有失败则汇总 Err，
/// 带文件路径、失败键/值、成功与失败条数。
#[cfg(windows)]
#[derive(Default)]
struct RegApplyTally {
    applied: usize,
    failed: Vec<String>,
}

#[cfg(windows)]
impl RegApplyTally {
    fn finish(&self, path: &str) -> Result<(), String> {
        if self.failed.is_empty() {
            Ok(())
        } else {
            Err(format!(
                ".reg：{path} 应用失败：{} 项失败 / {} 项成功；{}",
                self.failed.len(),
                self.applied,
                self.failed.join("；")
            ))
        }
    }
}

#[cfg(windows)]
fn apply_reg_file(
    target: char,
    path: &str,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!(".reg：读取 {path} 失败：{e}"))?;
    let text = decode_reg_text(&bytes);
    let report = parse_reg_text_report(&text);
    for msg in &report.rejected {
        log(&format!(".reg：{msg}"));
    }
    if !report.rejected.is_empty() {
        // 解析阶段就有不支持/非法条目：不静默跳过，整份文件拒绝应用（尚未触碰任何 hive）。
        let mut preview: Vec<String> = report.rejected.iter().take(5).cloned().collect();
        if report.rejected.len() > preview.len() {
            preview.push(format!("…共 {} 条", report.rejected.len()));
        }
        return Err(format!(
            ".reg：{path} 含 {} 条不支持/非法的条目，已拒绝应用：{}",
            report.rejected.len(),
            preview.join("；")
        ));
    }
    let ops = report.ops;
    if ops.is_empty() {
        log(&format!(".reg：{path} 没有可应用的项"));
        return Ok(());
    }
    let mut tally = RegApplyTally::default();
    for (hive_name, list) in ops {
        let (rel, sub) = match hive_name {
            "SOFTWARE" => ("Windows\\System32\\config\\SOFTWARE", "PalOptSoftware"),
            "SYSTEM" => ("Windows\\System32\\config\\SYSTEM", "PalOptSystem"),
            "DEFAULT_USER" => ("Users\\Default\\NTUSER.DAT", "PalOptDefault"),
            "DEFAULT" => ("Windows\\System32\\config\\DEFAULT", "PalOptDefaultCfg"),
            _ => continue,
        };
        let h = Hive::load(target, rel, sub, backup, log)
            .map_err(|e| format!(".reg：{path} 应用失败：{e}"))?;
        let total = list.len();
        let applied = run_reg_ops(
            path,
            hive_name,
            list,
            &mut tally.failed,
            |op| match op {
                RegOp::DeleteKey(k) => h.delete_key(k),
                RegOp::DeleteValue { key, name } => h.delete_value(key, name.as_deref()),
                RegOp::Set {
                    key,
                    name,
                    ty,
                    data,
                } => h.set_bytes(key, name.as_deref(), *ty, data),
            },
            log,
        );
        tally.applied += applied;
        if applied == total {
            log(&format!(".reg：已应用到 {hive_name}：{path}"));
        } else {
            log(&format!(
                ".reg：部分应用到 {hive_name}：{path}（成功 {applied}/{total} 项，失败 {} 项）",
                total - applied
            ));
        }
    }
    tally.finish(path)
}

// ---------------------------------------------------------------- 钩子

/// 按 Windows（MSVC 运行时）命令行规则拆分钩子参数（P2-14）：
/// - 空白分隔；双引号内的空白保留；成对空引号 `""` 产生一个空参数（不再被丢弃）；
/// - `2n` 个反斜杠 + `"` → `n` 个反斜杠并切换引号；`2n+1` 个反斜杠 + `"` → `n` 个反斜杠 + 字面量 `"`；
/// - 引号未闭合属于写错的参数（以前会静默吃掉引号），直接返回 Err 让钩子在校验阶段失败；
/// - 其余反斜杠原样保留。
fn split_args(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    let mut has_arg = false;
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '"' => {
                quote = !quote;
                has_arg = true;
            }
            '\\' => {
                let mut n = 1usize;
                while it.peek() == Some(&'\\') {
                    it.next();
                    n += 1;
                }
                if it.peek() == Some(&'"') {
                    it.next();
                    for _ in 0..n / 2 {
                        cur.push('\\');
                    }
                    if n % 2 == 1 {
                        cur.push('"');
                    } else {
                        quote = !quote;
                    }
                } else {
                    for _ in 0..n {
                        cur.push('\\');
                    }
                }
                has_arg = true;
            }
            c if c.is_whitespace() && !quote => {
                if has_arg {
                    out.push(std::mem::take(&mut cur));
                    has_arg = false;
                }
            }
            c => {
                cur.push(c);
                has_arg = true;
            }
        }
    }
    if quote {
        return Err("参数中的双引号没有闭合".into());
    }
    if has_arg {
        out.push(cur);
    }
    Ok(out)
}

fn hook_log_path(store: char, name: &str) -> String {
    format!("{store}:\\Palingenesis\\logs\\{name}")
}

fn run_after_apply_hook(
    store: char,
    target: char,
    h: &HookCmd,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if h.is_empty() {
        return Ok(());
    }
    let resolved_cmd = resolve_store_path(store, &h.cmd);
    let log_path = hook_log_path(store, "hook-after-apply.log");
    if let Some(d) = Path::new(&log_path).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let (stdout, stderr) = match &file {
        Some(f) => (
            std::process::Stdio::from(f.try_clone().map_err(|e| e.to_string())?),
            std::process::Stdio::from(f.try_clone().map_err(|e| e.to_string())?),
        ),
        None => (std::process::Stdio::null(), std::process::Stdio::null()),
    };
    let cmd = resolved_cmd.as_str();
    let ext = Path::new(cmd)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    // 先把参数拆好：引号未闭合等语法错误在 spawn 前就返回 Err（不静默丢掉字符）。
    let args = split_args(&h.args).map_err(|e| format!("F1 钩子参数无效：{e}"))?;
    let mut c = if matches!(ext.as_str(), "cmd" | "bat") {
        let mut c = Command::new(crate::system32("cmd.exe"));
        c.arg("/c").arg(cmd);
        for a in &args {
            c.arg(a);
        }
        c
    } else if ext == "ps1" {
        let mut c = Command::new(crate::system32("WindowsPowerShell\\v1.0\\powershell.exe"));
        c.arg("-NoProfile")
            .arg("-ExecutionPolicy")
            .arg("Bypass")
            .arg("-File")
            .arg(cmd);
        for a in &args {
            c.arg(a);
        }
        c
    } else {
        let mut c = Command::new(cmd);
        for a in &args {
            c.arg(a);
        }
        c
    };
    c.env("PAL_TARGET", format!("{target}:\\"))
        .env("PAL_STORE", format!("{store}:\\"))
        .env("PAL_PE_DIR", crate::exe_dir());
    if h.hidden {
        crate::hide_console(&mut c);
    }
    c.stdout(stdout)
        .stderr(stderr)
        .stdin(std::process::Stdio::null());
    log(&format!("F1 执行：{cmd} {}", h.args));
    let mut child = c.spawn().map_err(|e| format!("启动 F1 钩子失败：{e}"))?;
    if !h.wait {
        log("F1 不等待退出（后台运行）");
        return Ok(());
    }
    let start = std::time::Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => {
                log(&format!("F1 退出码 {}", st.code().unwrap_or(-1)));
                if !st.success() && h.fail_abort {
                    return Err(format!("F1 钩子失败（退出码 {}）", st.code().unwrap_or(-1)));
                }
                return Ok(());
            }
            None => {
                if start.elapsed() > std::time::Duration::from_secs(1800) {
                    let _ = child.kill();
                    return Err("F1 钩子超时（30 分钟）已终止".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
    }
}

fn hook_invocation(rel_under_scripts: &str, args: &str) -> String {
    let ext = Path::new(rel_under_scripts)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "cmd" | "bat") {
        if args.trim().is_empty() {
            format!("call \"%~dp0{rel_under_scripts}\"")
        } else {
            format!("call \"%~dp0{rel_under_scripts}\" {args}")
        }
    } else if matches!(ext.as_str(), "ps1") {
        format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%~dp0{rel_under_scripts}\" {args}")
    } else if args.trim().is_empty() {
        format!("\"%~dp0{rel_under_scripts}\"")
    } else {
        format!("\"%~dp0{rel_under_scripts}\" {args}")
    }
}

fn setup_hook_f2(
    store: char,
    target: char,
    h: &HookCmd,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let scripts = format!("{target}:\\Windows\\Setup\\Scripts");
    let pal = format!("{scripts}\\Palingenesis");
    std::fs::create_dir_all(&pal).map_err(|e| e.to_string())?;
    let resolved = resolve_store_path(store, &h.cmd);
    let src = Path::new(resolved.as_str());
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("setup-hook.cmd");
    let rel = format!("Palingenesis\\f2_{name}");
    let dst = format!("{scripts}\\{rel}");
    if let Some(d) = Path::new(&dst).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::copy(src, &dst).map_err(|e| format!("复制 F2 钩子失败：{e}"))?;
    let setup_cmd = format!("{scripts}\\SetupComplete.cmd");
    // F2 使用独立标记块按字节追加，绝不覆盖已有内容，也不碰内部 SYSTEM 引导块。
    let body = crate::postboot::f2_marker_body(&hook_invocation(&rel, &h.args));
    crate::postboot::append_marker_block(
        Path::new(&setup_cmd),
        crate::postboot::F2_BEGIN,
        crate::postboot::F2_END,
        &body,
    )
    .map_err(|e| {
        let _ = std::fs::remove_file(&dst);
        format!("写入 F2 标记块失败：{e}")
    })?;
    log(&format!("F2：已写入 {setup_cmd}（{rel}，独立标记块）"));
    Ok(())
}

fn setup_hook_f3(
    store: char,
    target: char,
    h: &HookCmd,
    unattended: bool,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let scripts = format!("{target}:\\Windows\\Setup\\Scripts");
    let pal = format!("{scripts}\\Palingenesis");
    std::fs::create_dir_all(&pal).map_err(|e| e.to_string())?;
    let resolved = resolve_store_path(store, &h.cmd);
    let src = Path::new(resolved.as_str());
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("first-logon.cmd");
    let rel = format!("Palingenesis\\f3_{name}");
    let dst = format!("{scripts}\\{rel}");
    if let Some(d) = Path::new(&dst).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::copy(src, &dst).map_err(|e| format!("复制 F3 钩子失败：{e}"))?;
    // 用同目录的包装脚本把输出重定向到用户可写目录，避免 RunOnce 命令里嵌套引号。
    let wrapper_name = f3_wrapper_name(h);
    let wrapper = format!("{pal}\\{wrapper_name}");
    let inner = hook_invocation(&format!("f3_{name}"), &h.args);
    let body = f3_wrapper_body(&inner);
    std::fs::write(&wrapper, body.as_bytes())
        .map_err(|e| format!("写 F3 包装脚本失败：{e}"))?;
    if unattended {
        // 无人值守：F3 已登记在 unattend FirstLogonCommands（排在自动登录清理之前），
        // 不再重复登记 RunOnce，避免首次登录执行两次。
        log(&format!("F3：已由 FirstLogonCommands 登记（{rel}）"));
        return Ok(());
    }
    let run = format!(
        "cmd.exe /c \"%SystemDrive%\\Windows\\Setup\\Scripts\\Palingenesis\\{wrapper_name}\""
    );
    let hive = Hive::load(
        target,
        "Users\\Default\\NTUSER.DAT",
        "PalOptDefault",
        backup,
        log,
    )?;
    hive.set_string(
        "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
        "PalingenesisFirstLogon",
        &run,
    )?;
    log(&format!("F3：RunOnce 已设置（{rel}）"));
    Ok(())
}

// ---------------------------------------------------------------- 总入口

/// 本次离线写入使用的注册表备份主目录。
/// 桌面阶段已解析时沿用其结论（相对存储分区或已确认的安全绝对路径），
/// 不在 PE 里按新盘符重新判定，避免误回退。
fn reg_backup_primary_ex(
    store: char,
    target: char,
    install: &InstallOptions,
    log: &mut dyn FnMut(&str),
) -> (String, bool) {
    let rel = install.reg_backup_store_rel.trim();
    let resolved_abs = install.reg_backup_dir.trim();
    if !rel.is_empty() {
        let rel = if rel.starts_with('\\') {
            rel.to_string()
        } else {
            format!("\\{rel}")
        };
        (format!("{store}:{rel}"), false)
    } else if install.reg_backup_resolved && !resolved_abs.is_empty() {
        (resolved_abs.to_string(), false)
    } else {
        let res = resolve_reg_backup_dir(
            store,
            Some(target),
            &install.reg_backup_dir,
            install.clear_other_disks,
        );
        let fell_back = res.note.is_some();
        if let Some(note) = &res.note {
            log(note);
        }
        (res.absolute, fell_back)
    }
}

// ---------------------------------------------------------------- 高级选项动态计划与独立事务

/// 高级选项执行阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvPhase {
    /// PE 内执行/写入（计入第 3 张卡 PE 进度）
    Pe,
    /// PE 内附加操作（PE 修复箱主体；计入第 3 张卡）
    PeAux,
    /// 进入系统后执行（PE 只登记，不占 PE 进度、不阻塞重启）
    Postboot,
}

/// 单项高级选项状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvStatus {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
    Waiting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdvItem {
    pub id: String,
    pub name: String,
    pub phase: AdvPhase,
    pub status: AdvStatus,
    pub detail: String,
    pub error: Option<String>,
    pub irreversible: bool,
}

impl AdvItem {
    fn new(id: &str, name: &str, phase: AdvPhase, detail: &str) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            phase,
            status: AdvStatus::Pending,
            detail: detail.to_string(),
            error: None,
            irreversible: false,
        }
    }
    pub fn is_pe_item(&self) -> bool {
        self.phase != AdvPhase::Postboot
    }
    /// 需要 PE 内执行/写入的工作：PE 内高级选项、附加操作，以及 F2/F3 的挂接/登记。
    pub fn needs_pe_work(&self) -> bool {
        self.is_pe_item() || matches!(self.id.as_str(), "hook_f2" | "hook_f3")
    }
    pub fn is_failed(&self) -> bool {
        self.status == AdvStatus::Failed
    }
    pub fn is_skipped(&self) -> bool {
        self.status == AdvStatus::Skipped
    }
    pub fn is_done(&self) -> bool {
        self.status == AdvStatus::Done
    }
}

/// 按已勾选高级选项 + 运行方案生成动态计划（未勾选项不出现）。
/// 全开冲突：无人值守优先，BypassNRO 标“跳过 · 与无人值守二选一”，不计失败。
pub fn build_advanced_plan(task: &crate::deploy::Task) -> Vec<AdvItem> {
    let opt = &task.install;
    let win11 = crate::drivers::TargetOs::from_version(task.target_os_major, task.target_os_build)
        == crate::drivers::TargetOs::Win11;
    let mut v: Vec<AdvItem> = Vec::new();
    let mut push = |item: AdvItem| v.push(item);

    let has_driver = !task.custom_driver_dir.trim().is_empty()
        || task.custom_drivers_staged && task.install.force_nvme
        || task.install.force_nvme
        || task.install.force_usb3_all
        || task.install.force_storage_controller;
    if has_driver {
        push(AdvItem::new(
            "driver_f5",
            "自定义驱动 F5",
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.unattended {
        let user = opt.effective_username();
        let user = if user.is_empty() { "Administrator" } else { user };
        push(AdvItem::new(
            "unattended",
            &format!("无人值守（{user}）"),
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.desktop_this_pc {
        push(AdvItem::new(
            "desktop_icon",
            "桌面显示「此电脑」图标",
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.disable_uac {
        push(AdvItem::new("uac_off", "禁用 UAC", AdvPhase::Pe, "等待确认"));
    }
    if opt.block_bitlocker_auto {
        push(AdvItem::new(
            "bitlocker_off",
            "关闭 BitLocker 自动加密",
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.bypass_win11_hw {
        push(AdvItem::new(
            "win11_bypass",
            "绕过 Win11 硬件限制",
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.bypass_nro || opt.bypass_nro_conflict {
        let mut it = AdvItem::new(
            "bypass_nro",
            "跳过 Win11 联网账户要求",
            AdvPhase::Pe,
            "等待确认",
        );
        if opt.unattended || opt.bypass_nro_conflict {
            it.status = AdvStatus::Skipped;
            it.detail = "跳过 · 与无人值守二选一".into();
        }
        push(it);
    }
    if !opt.reg_files.is_empty() {
        push(AdvItem::new(
            "reg_import",
            &format!("导入注册表（{} 个文件）", opt.reg_files.len()),
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    // 顺序：F2/F3 脚本复制与任务登记 → F1 安装后命令 → PE 修复箱主体。
    if opt.hook_setup.as_ref().is_some_and(|h| !h.is_empty()) {
        let mut it = AdvItem::new(
            "hook_f2",
            "F2 系统部署中运行命令",
            AdvPhase::Postboot,
            "待首次启动 · SetupComplete.cmd 已挂接",
        );
        it.status = AdvStatus::Waiting;
        push(it);
    }
    if opt
        .hook_first_logon
        .as_ref()
        .is_some_and(|h| !h.is_empty())
    {
        let mut it = AdvItem::new(
            "hook_f3",
            "F3 首次进桌面运行命令",
            AdvPhase::Postboot,
            "待首次登录 · RunOnce 已登记",
        );
        it.status = AdvStatus::Waiting;
        push(it);
    }
    if opt
        .hook_after_apply
        .as_ref()
        .is_some_and(|h| !h.is_empty())
    {
        push(AdvItem::new(
            "hook_f1",
            "F1 安装后运行命令",
            AdvPhase::Pe,
            "等待确认",
        ));
    }
    if opt.pe_rescue || task.pe_rescue_enabled {
        push(AdvItem::new(
            "pe_rescue",
            "注入 PE 修复箱",
            AdvPhase::PeAux,
            "等待确认",
        ));
    }
    if opt.unattended {
        let mut it = AdvItem::new(
            "auto_logon_clean",
            "自动登录清理",
            AdvPhase::Postboot,
            "待首次登录 · 最后执行",
        );
        it.status = AdvStatus::Waiting;
        push(it);
    }
    if opt.pe_rescue || task.pe_rescue_enabled {
        let mut it = AdvItem::new(
            "pe_rescue_clean",
            "PE 修复箱首次启动自清理",
            AdvPhase::Postboot,
            "待新系统首次启动",
        );
        it.status = AdvStatus::Waiting;
        push(it);
    }
    if opt.clear_other_disks {
        let mut it = AdvItem::new(
            "clear_disks",
            "清空其他硬盘",
            AdvPhase::Postboot,
            "待进入新系统后执行 · 系统端重新校验保护盘",
        );
        if opt.full_disk_wipe {
            // 全开冲突消解：全盘清理软件护航会先护航再统一清盘，G9 不再重复清盘，
            // 否则 G9 会先清掉软件所在盘导致护航复制失败。
            it.status = AdvStatus::Skipped;
            it.detail = "跳过 · 已选择全盘清理软件护航（由护航统一清盘）".into();
        } else {
            it.status = AdvStatus::Waiting;
        }
        it.irreversible = true;
        push(it);
    }
    if opt.single_c_plan2 {
        let mut it = AdvItem::new(
            "merge_d",
            "D 分区融回 C（方案②）",
            AdvPhase::Postboot,
            "待进入系统后执行 · 日志回写校验后删除 D 并扩展 C",
        );
        it.status = AdvStatus::Waiting;
        push(it);
    }
    if opt.full_disk_wipe {
        let mut it = AdvItem::new(
            "escort",
            "全盘清理软件护航",
            AdvPhase::Postboot,
            "待进入系统后执行 · 先保日志与 escort 再清盘",
        );
        it.status = AdvStatus::Waiting;
        it.irreversible = true;
        push(it);
    }
    let _ = win11;
    if task.advanced_cancelled {
        for it in &mut v {
            it.status = AdvStatus::Skipped;
            it.detail = "跳过 · 用户取消高级选项".into();
        }
    }
    v
}

/// 是否有任何需要 PE 内执行/写入的项（含 F2/F3 挂接登记；用于第 3 张卡流程判断）。
pub fn has_pe_advanced_items(items: &[AdvItem]) -> bool {
    items.iter().any(|i| {
        i.needs_pe_work() && matches!(i.status, AdvStatus::Pending | AdvStatus::Waiting)
    })
}

/// 是否有任何已勾选高级选项或附加操作（含进入系统后任务）。
pub fn has_any_advanced_items(items: &[AdvItem]) -> bool {
    !items.is_empty()
}

/// 单项事务快照：执行前复制可能被修改的 hive，失败时只恢复本项涉及的文件，
/// 保留此前已成功项对共享 hive 的修改（不覆盖其他项）。
struct HiveTx {
    dir: PathBuf,
    saved: Vec<(PathBuf, PathBuf)>,
}

impl HiveTx {
    fn begin(target: char, rels: &[&str]) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "pal-hivetx-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建 hive 事务快照目录失败：{e}"))?;
        let mut saved = Vec::new();
        for (i, rel) in rels.iter().enumerate() {
            let src = PathBuf::from(format!("{target}:\\{rel}"));
            if !src.is_file() {
                continue;
            }
            let dst = dir.join(format!("{i}.hive"));
            std::fs::copy(&src, &dst)
                .map_err(|e| format!("快照 {src:?} 失败：{e}"))?;
            saved.push((src, dst));
        }
        Ok(Self { dir, saved })
    }

    fn rollback(&self, log: &mut dyn FnMut(&str)) {
        for (src, bak) in &self.saved {
            match std::fs::copy(bak, src) {
                Ok(_) => log(&format!("已回滚本项 hive 修改：{}", src.display())),
                Err(e) => log(&format!("[!] 回滚 hive {} 失败：{e}", src.display())),
            }
        }
    }
}

impl Drop for HiveTx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const HIVE_SOFTWARE: &str = "Windows\\System32\\config\\SOFTWARE";
const HIVE_SYSTEM: &str = "Windows\\System32\\config\\SYSTEM";
const HIVE_DEFAULT_USER: &str = "Users\\Default\\NTUSER.DAT";
const HIVE_DEFAULT_CFG: &str = "Windows\\System32\\config\\DEFAULT";

fn run_tx_item<F>(
    target: char,
    rels: &[&str],
    log: &mut dyn FnMut(&str),
    f: F,
) -> Result<(), String>
where
    F: FnOnce(&mut dyn FnMut(&str)) -> Result<(), String>,
{
    let tx = HiveTx::begin(target, rels)?;
    let r = f(log);
    if r.is_err() {
        tx.rollback(log);
    }
    r
}

fn apply_desktop_this_pc(
    target: char,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let h = Hive::load(target, HIVE_DEFAULT_USER, "PalOptDefault", backup, log)?;
    for k in [
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\HideDesktopIcons\\NewStartPanel",
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\HideDesktopIcons\\ClassicStartMenu",
    ] {
        h.set_dword(k, "{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 0)?;
    }
    log("已设置：桌面显示「此电脑」图标");
    Ok(())
}

fn apply_disable_uac(
    target: char,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let h = Hive::load(target, HIVE_SOFTWARE, "PalOptSoftware", backup, log)?;
    let k = "Microsoft\\Windows\\CurrentVersion\\Policies\\System";
    h.set_dword(k, "EnableLUA", 0)?;
    h.set_dword(k, "ConsentPromptBehaviorAdmin", 0)?;
    h.set_dword(k, "PromptOnSecureDesktop", 0)?;
    log("已设置：禁用 UAC");
    Ok(())
}

fn apply_block_bitlocker_auto(
    target: char,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let h = Hive::load(target, HIVE_SYSTEM, "PalOptSystem", backup, log)?;
    let cs = control_set_name(h.get_dword("Select", "Current"));
    h.set_dword(
        &format!("{cs}\\Control\\BitLocker"),
        "PreventDeviceEncryption",
        1,
    )?;
    log(&format!("已设置：关闭 BitLocker 自动加密（{cs}）"));
    Ok(())
}

fn apply_bypass_nro(
    target: char,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let h = Hive::load(target, HIVE_SOFTWARE, "PalOptSoftware", backup, log)?;
    h.set_dword("Microsoft\\Windows\\CurrentVersion\\OOBE", "BypassNRO", 1)?;
    log("已设置：绕过 Win11 联网账户要求（BypassNRO）");
    Ok(())
}

fn apply_bypass_win11_hw(
    target: char,
    backup: &RegBackupPlan<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let h = Hive::load(target, HIVE_SYSTEM, "PalOptSystem", backup, log)?;
    let k = "Setup\\LabConfig";
    for name in [
        "BypassTPMCheck",
        "BypassSecureBootCheck",
        "BypassRAMCheck",
        "BypassStorageCheck",
        "BypassCPUCheck",
    ] {
        h.set_dword(k, name, 1)?;
    }
    log("已设置：绕过 Win11 硬件限制（LabConfig）");
    Ok(())
}

/// 执行全部 PE 内高级选项，逐项独立事务/回退，任何单项失败只记录本项，绝不返回 Err。
/// 进入系统后任务只登记为 Waiting（不占 PE 进度）。
#[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
pub fn apply_advanced_options(
    store: char,
    target: char,
    task: &crate::deploy::Task,
    log: &mut dyn FnMut(&str),
    on_fallback: &mut dyn FnMut(),
    mut on_item: impl FnMut(&AdvItem),
) -> Vec<AdvItem> {
    let mut items = build_advanced_plan(task);
    if items.is_empty() {
        return items;
    }
    let mut owned = task.clone();
    owned.install.normalize_unattended();
    if owned.install.unattended && owned.install.username.trim().is_empty() {
        owned.install.username = "Administrator".into();
    }
    let secret = if owned.install.password.is_empty() {
        take_staged_password(store).ok().flatten().unwrap_or_default()
    } else {
        cleanup_password_secret(store);
        owned.install.password.clone()
    };
    if !secret.is_empty() {
        owned.install.password = secret.clone();
    }
    let mut raw_log = |s: &str| {
        let clean = redact_password_text(s, &secret);
        log(&clean);
    };
    let log = &mut raw_log;
    let fallback = format!("{store}:{REG_BACKUP_SUBDIR}");
    let (primary, resolution_fell_back) =
        reg_backup_primary_ex(store, target, &owned.install, log);
    if resolution_fell_back {
        on_fallback();
    }
    let backup = RegBackupPlan::new(primary.clone(), fallback, Box::new(on_fallback));
    log(&format!("注册表备份位置：{primary}"));
    log("开始按动态计划执行 PE 内高级选项（逐项独立事务）…");

    let win11 = crate::drivers::TargetOs::from_version(task.target_os_major, task.target_os_build)
        == crate::drivers::TargetOs::Win11;
    let mut unattended_ok = true;

    for idx in 0..items.len() {
        let id = items[idx].id.clone();
        // 进入系统后任务默认只登记等待；其中 F2/F3 必须在 PE 内完成脚本复制与挂接/登记。
        if !items[idx].is_pe_item() {
            let is_hook_reg = matches!(id.as_str(), "hook_f2" | "hook_f3")
                && items[idx].status == AdvStatus::Waiting;
            if !is_hook_reg {
                on_item(&items[idx]);
                continue;
            }
            items[idx].status = AdvStatus::Running;
            on_item(&items[idx]);
            let reg: Result<String, String> = match id.as_str() {
                "hook_f2" => {
                    if let Some(h) = owned.install.hook_setup.as_ref().filter(|h| !h.is_empty()) {
                        setup_hook_f2(store, target, h, log)
                            .map(|_| "待首次启动 · SetupComplete.cmd 已挂接".to_string())
                    } else {
                        Ok("待首次启动 · 未配置".into())
                    }
                }
                "hook_f3" => {
                    if let Some(h) = owned
                        .install
                        .hook_first_logon
                        .as_ref()
                        .filter(|h| !h.is_empty())
                    {
                        run_tx_item(target, &[HIVE_DEFAULT_USER], log, |l| {
                            setup_hook_f3(store, target, h, owned.install.unattended, &backup, l)
                        })
                        .map(|_| {
                            if owned.install.unattended {
                                "待首次登录 · FirstLogonCommands 已登记（在自动登录清理之前执行）".to_string()
                            } else {
                                "待首次登录 · RunOnce 已登记".to_string()
                            }
                        })
                    } else {
                        Ok("待首次登录 · 未配置".into())
                    }
                }
                _ => Ok(String::new()),
            };
            match reg {
                Ok(detail) => {
                    items[idx].status = AdvStatus::Waiting;
                    items[idx].detail = detail;
                }
                Err(e) => {
                    items[idx].status = AdvStatus::Failed;
                    items[idx].detail = if id == "hook_f2" {
                        "失败 · 已移除本项脚本片段".into()
                    } else {
                        "失败 · 提交任务列表失败，已移除".into()
                    };
                    items[idx].error = Some(e.clone());
                    log(&format!(
                        "[高级选项] {} 挂接失败（仅记录本项，继续后续项）：{e}",
                        items[idx].name
                    ));
                }
            }
            on_item(&items[idx]);
            continue;
        }
        if items[idx].status != AdvStatus::Pending {
            on_item(&items[idx]);
            continue;
        }
        items[idx].status = AdvStatus::Running;
        on_item(&items[idx]);
        let r: Result<String, String> = match id.as_str() {
            "unattended" => {
                let tx = HiveTx::begin(target, &[HIVE_SOFTWARE, HIVE_SYSTEM]).ok();
                match apply_unattend_and_basic(target, &owned, &backup, log) {
                    Ok(mut guard) => {
                        guard.disarm();
                        Ok("完成 · PE 写 unattend.xml".into())
                    }
                    Err(e) => {
                        unattended_ok = false;
                        // 独立事务回滚：恢复本项执行前的 hive 快照（不覆盖其他已成功项），
                        // 快照不可用时至少清掉本次写入的自动登录密码。
                        if let Some(tx) = tx {
                            tx.rollback(log);
                        } else {
                            clear_autologon_registry(target, &backup, log);
                        }
                        Err(format!("失败 · 回退手动 OOBE（{e}）"))
                    }
                }
            }
            "desktop_icon" => run_tx_item(target, &[HIVE_DEFAULT_USER], log, |l| {
                apply_desktop_this_pc(target, &backup, l)
            })
            .map(|_| "完成 · PE 写默认用户 hive".into()),
            "uac_off" => run_tx_item(target, &[HIVE_SOFTWARE], log, |l| {
                apply_disable_uac(target, &backup, l)
            })
            .map(|_| "完成 · PE 写 SOFTWARE hive".into()),
            "bitlocker_off" => run_tx_item(target, &[HIVE_SYSTEM], log, |l| {
                apply_block_bitlocker_auto(target, &backup, l)
            })
            .map(|_| "完成 · PE 写 SYSTEM hive".into()),
            "win11_bypass" => {
                if win11 {
                    run_tx_item(target, &[HIVE_SYSTEM], log, |l| {
                        apply_bypass_win11_hw(target, &backup, l)
                    })
                    .map(|_| "完成 · PE 写 LabConfig".into())
                } else {
                    Ok("__SKIP__跳过 · 仅适用于 Win11 镜像".into())
                }
            }
            "bypass_nro" => {
                if owned.install.unattended {
                    Ok("__SKIP__跳过 · 与无人值守二选一".into())
                } else if win11 {
                    run_tx_item(target, &[HIVE_SOFTWARE], log, |l| {
                        apply_bypass_nro(target, &backup, l)
                    })
                    .map(|_| "完成 · PE 写 BypassNRO".into())
                } else {
                    Ok("__SKIP__跳过 · 仅适用于 Win11 镜像".into())
                }
            }
            "reg_import" => run_tx_item(
                target,
                &[HIVE_SOFTWARE, HIVE_SYSTEM, HIVE_DEFAULT_USER, HIVE_DEFAULT_CFG],
                log,
                |l| {
                    for f in &owned.install.reg_files {
                        if f.trim().is_empty() {
                            continue;
                        }
                        let p = reg_file_for_apply(store, f)?
                            .ok_or_else(|| format!("缺少注册表文件：{f}"))?;
                        apply_reg_file(target, &p, &backup, l)?;
                    }
                    Ok(())
                },
            )
            .map(|_| format!("完成 · PE 离线导入（{} 个文件）", owned.install.reg_files.len())),
            "hook_f1" => {
                if let Some(h) = owned.install.hook_after_apply.as_ref() {
                    run_after_apply_hook(store, target, h, log)
                        .map(|_| "完成 · PE 立即执行".to_string())
                } else {
                    Ok("__SKIP__跳过 · 未配置".into())
                }
            }
            "driver_f5" => {
                let mut driver_log = |s: &str| log(s);
                crate::deploy::apply_offline_drivers(store, target, &owned, &mut driver_log)
                    .map(|_| "完成 · PE 离线注入".to_string())
            }
            "pe_rescue" => {
                let mut rescue_log = |s: &str| log(s);
                crate::deploy::install_pe_rescue(store, target, &owned, &mut rescue_log)
                    .map(|_| "完成 · 已写入 PE 修复入口".to_string())
            }
            _ => Ok("__SKIP__跳过 · 未识别项".into()),
        };
        match r {
            Ok(msg) if msg.starts_with("__SKIP__") => {
                items[idx].status = AdvStatus::Skipped;
                items[idx].detail = msg["__SKIP__".len()..].to_string();
            }
            Ok(msg) => {
                items[idx].status = AdvStatus::Done;
                items[idx].detail = msg;
            }
            Err(e) => {
                items[idx].status = AdvStatus::Failed;
                items[idx].detail = "失败 · 已回退本项".to_string();
                items[idx].error = Some(e.clone());
                log(&format!("[高级选项] {} 失败（仅记录本项，继续后续项）：{e}", items[idx].name));
            }
        }
        on_item(&items[idx]);
    }

    // 无人值守失败时：自动登录清理不注册（标记跳过，不计失败）。
    if !unattended_ok {
        for it in &mut items {
            if it.id == "auto_logon_clean" {
                it.status = AdvStatus::Skipped;
                it.detail = "跳过 · 无人值守未生效".into();
                on_item(it);
            }
        }
    }
    // 登记进入系统后任务的等待文案（PE 只登记，不执行；F2/F3 的文案已在上面按实际挂接结果写入）。
    for it in &mut items {
        if it.phase == AdvPhase::Postboot && it.status == AdvStatus::Waiting {
            let detail = match it.id.as_str() {
                "hook_f2" | "hook_f3" => continue,
                "auto_logon_clean" => "待首次登录 · 最后执行",
                "pe_rescue_clean" => "待新系统首次启动",
                "clear_disks" => "待进入新系统后执行 · 系统端重新校验保护盘",
                "merge_d" => "待进入系统后执行 · 日志回写校验后融回",
                "escort" => "待进入系统后执行 · 先保日志与 escort 再清盘",
                _ => "",
            };
            if !detail.is_empty() {
                it.detail = detail.to_string();
                on_item(it);
            }
        }
    }
    let failed = items.iter().filter(|i| i.is_failed()).count();
    log(&format!(
        "PE 内高级选项执行结束：{} 项失败（失败仅记录本项，不影响重装结果与重启）",
        failed
    ));
    items
}

/// 兼容包装：返回 PE 内高级选项是否全部成功（旧调用方使用；部署核心改用 [`apply_advanced_options`]）。
pub fn apply_offline_with_fallback(
    store: char,
    target: char,
    task: &crate::deploy::Task,
    log: &mut dyn FnMut(&str),
    on_fallback: &mut dyn FnMut(),
) -> Result<(), String> {
    let items = apply_advanced_options(store, target, task, log, on_fallback, |_| {});
    let fails: Vec<String> = items
        .iter()
        .filter(|i| i.is_failed())
        .map(|i| format!("{}：{}", i.name, i.error.clone().unwrap_or_default()))
        .collect();
    if fails.is_empty() {
        Ok(())
    } else {
        Err(fails.join("；"))
    }
}

/// 兼容入口：不需要实时回退通知的调用方使用。
pub fn apply_offline(
    store: char,
    target: char,
    task: &crate::deploy::Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut noop = || {};
    apply_offline_with_fallback(store, target, task, log, &mut noop)
}

// ---------------------------------------------------------------- G9 清空其他磁盘

/// G9 可清空的磁盘序号：排除目标盘、可移动盘，以及含存储/PE/系统盘的磁盘。
pub fn clearable_other_disks(
    snap: &crate::hw::Snapshot,
    store: Option<char>,
    target_disk: u32,
    exe_drive: Option<char>,
    sys_drive: Option<char>,
) -> Vec<u32> {
    snap.disks
        .iter()
        .filter(|d| {
            d.index != target_disk
                && !d.removable
                && !d.dynamic
                && !crate::escort::disk_protected_from_full_wipe(d)
        })
        .filter(|d| {
            !d.parts.iter().any(|p| {
                matches!(p.letter, Some(c) if store.map(|s| c.eq_ignore_ascii_case(&s)).unwrap_or(false)
                    || exe_drive.map(|e| c.eq_ignore_ascii_case(&e)).unwrap_or(false)
                    || sys_drive.map(|s| c.eq_ignore_ascii_case(&s)).unwrap_or(false))
            })
        })
        .map(|d| d.index)
        .collect()
}

/// G9 临时脚本守卫：独占随机文件名（`create_new` 防止预先放置/符号链接劫持），
/// 离开作用域时无论成功、出错还是 panic 都尝试删除；正常路径显式删除并报告失败。
struct TempScriptFile {
    path: PathBuf,
    removed: bool,
}

impl TempScriptFile {
    fn create(prefix: &str, contents: &str) -> Result<Self, String> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        for _ in 0..32 {
            // RandomState 每实例取自系统随机种子；再混入 pid / 序号 / 时间，名字不可预测。
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u32(std::process::id());
            h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
            );
            let path = std::env::temp_dir().join(format!("{prefix}-{:016x}.txt", h.finish()));
            let f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path);
            match f {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(contents.as_bytes()).and_then(|_| f.sync_all()) {
                        drop(f);
                        let _ = std::fs::remove_file(&path);
                        return Err(format!("写 G9 临时脚本 {} 失败：{e}", path.display()));
                    }
                    return Ok(Self {
                        path,
                        removed: false,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("创建 G9 临时脚本失败：{e}")),
            }
        }
        Err("创建 G9 临时脚本失败：连续随机文件名冲突".into())
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn remove(&mut self) -> Result<(), String> {
        if self.removed {
            return Ok(());
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "删除 G9 临时脚本 {} 失败：{e}",
                    self.path.display()
                ));
            }
        }
        self.removed = true;
        Ok(())
    }
}

impl Drop for TempScriptFile {
    fn drop(&mut self) {
        if !self.removed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// 用独占临时脚本文件执行一次闭包；闭包返回任何结果（含 Err）都会清理脚本（守卫 + 显式检查）。
fn with_temp_script<T>(
    prefix: &str,
    contents: &str,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = TempScriptFile::create(prefix, contents)?;
    let r = f(guard.path());
    let cleanup = guard.remove();
    match (r, cleanup) {
        (Ok(v), Ok(())) => Ok(v),
        (Ok(_), Err(e)) => Err(e),
        (Err(mut e), Err(ce)) => {
            e.push('；');
            e.push_str(&ce);
            Err(e)
        }
        (Err(e), Ok(())) => Err(e),
    }
}

/// diskpart 常见 0 退出码但实际失败：逐条检查本地化/英文错误标记。
/// 返回命中的标记（短），未命中返回 None。
fn diskpart_error_marker(text: &str) -> Option<&'static str> {
    const MARKERS: &[&str] = &[
        "virtual disk service error",
        "diskpart has encountered an error",
        "diskpart has encountered an error:",
        "diskpart failed",
        "diskpart 遇到错误",
        "diskpart遇到错误",
        "diskpart 遇到一个错误",
        "虚拟磁盘服务错误",
        "the disk specified does not exist",
        "指定的磁盘不存在",
        "the system cannot find the file specified",
        "系统找不到指定的文件",
        "access is denied",
        "拒绝访问",
        "failed to clean",
        "unable to clean",
        "无法清除",
        "清除失败",
        "错误:",
        "错误：",
        "error:",
        "error：",
    ];
    let low = text.to_lowercase();
    MARKERS.iter().copied().find(|m| low.contains(m))
}

/// 判断 diskpart 是否成功：退出码必须为 0、输出非空，且不能出现“退出码 0 但输出报错”的标记。
fn diskpart_succeeded(code: i32, text: &str) -> Result<(), String> {
    if code != 0 {
        return Err(format!("diskpart 退出码 {code}"));
    }
    if let Some(m) = diskpart_error_marker(text) {
        return Err(format!(
            "diskpart 退出码 0 但输出报告错误（{m}）：{}",
            text.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("(空输出)")
        ));
    }
    if text.trim().is_empty() {
        return Err("diskpart 没有任何输出，无法确认操作结果".into());
    }
    Ok(())
}

pub fn clear_other_disks(
    store: char,
    target_disk: u32,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let snap = crate::hw::probe();
    let exe_drive = crate::exe_drive().chars().next().unwrap_or('X');
    let sys_drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next());
    let candidates =
        clearable_other_disks(&snap, Some(store), target_disk, Some(exe_drive), sys_drive);
    let mut cleaned = 0usize;
    for d in &snap.disks {
        if d.index == target_disk {
            log(&format!("G9：跳过目标磁盘 {}", d.index));
            continue;
        }
        if d.removable {
            log(&format!("G9：跳过可移动磁盘 {}", d.index));
            continue;
        }
        if !candidates.contains(&d.index) {
            log(&format!("G9：跳过含存储/PE/系统分区的磁盘 {}", d.index));
            continue;
        }
        log(&format!(
            "G9：清空其他磁盘 {}（{}）",
            d.index,
            d.model.clone().unwrap_or_default()
        ));
        let script = format!("select disk {}\r\nclean\r\n", d.index);
        let (code, text) = with_temp_script("pal-g9", &script, |path| {
            let mut c = Command::new(crate::system32("diskpart.exe"));
            crate::hide_console(&mut c);
            let out = c
                .arg("/s")
                .arg(path)
                .output()
                .map_err(|e| format!("启动 diskpart 失败：{e}"))?;
            let text = format!(
                "{}{}",
                crate::decode_console(&out.stdout),
                crate::decode_console(&out.stderr)
            );
            Ok((out.status.code().unwrap_or(-1), text))
        })
        .map_err(|e| format!("G9：清空磁盘 {} 失败：{e}", d.index))?;
        log(&text);
        if let Err(e) = diskpart_succeeded(code, &text) {
            return Err(format!("G9：清空磁盘 {} 失败：{e}", d.index));
        }
        cleaned += 1;
    }
    log(&format!("G9：已清空 {cleaned} 块其他磁盘"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_paths_are_volume_relative() {
        assert_eq!(
            staged_relative("D:\\Palingenesis\\payload\\reg\\00_a.reg").as_deref(),
            Some("\\Palingenesis\\payload\\reg\\00_a.reg")
        );
        assert_eq!(
            staged_relative("\\Palingenesis\\payload\\hooks\\f1_x.cmd").as_deref(),
            Some("\\Palingenesis\\payload\\hooks\\f1_x.cmd")
        );
        assert!(staged_relative("C:\\Users\\me\\a.reg").is_none());
        assert_eq!(
            resolve_store_path('E', "\\Palingenesis\\payload\\reg\\00_a.reg"),
            "E:\\Palingenesis\\payload\\reg\\00_a.reg"
        );
    }

    #[test]
    fn reg_backup_default_is_on_store_partition() {
        let r = resolve_reg_backup_dir('W', Some('C'), "", false);
        assert_eq!(r.store_rel.as_deref(), Some("\\Palingenesis\\RegBackup"));
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
        assert!(r.note.is_none());
        let r = resolve_reg_backup_dir('W', Some('C'), "  ", false);
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
        let r = resolve_reg_backup_dir('W', Some('C'), "\\Palingenesis\\RegBackup", false);
        assert_eq!(r.store_rel.as_deref(), Some("\\Palingenesis\\RegBackup"));
    }

    #[test]
    fn reg_backup_on_store_follows_store_letter() {
        let r = resolve_reg_backup_dir('W', Some('C'), "W:\\MyBackup\\Reg\\", false);
        assert_eq!(r.store_rel.as_deref(), Some("\\MyBackup\\Reg"));
        assert_eq!(r.absolute, "W:\\MyBackup\\Reg");
        assert!(r.note.is_none());
        let r = resolve_reg_backup_dir('W', Some('C'), "Backup/Reg", false);
        assert_eq!(r.store_rel.as_deref(), Some("\\Backup\\Reg"));
    }

    #[test]
    fn reg_backup_never_stays_on_formatted_target() {
        let r = resolve_reg_backup_dir('W', Some('C'), "C:\\Palingenesis\\RegBackup", false);
        assert_eq!(r.store_rel.as_deref(), Some("\\Palingenesis\\RegBackup"));
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
        assert!(r.note.as_deref().unwrap_or("").contains("目标分区"));
        // 目标分区上的任意目录都不能用
        let r = resolve_reg_backup_dir('W', Some('C'), "C:\\Users\\me\\Desktop\\bak", false);
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
    }

    #[test]
    fn reg_backup_other_disk_and_clear_other_disks() {
        let r = resolve_reg_backup_dir('W', Some('C'), "D:\\MyBackup\\", false);
        assert!(r.store_rel.is_none());
        assert_eq!(r.absolute, "D:\\MyBackup");
        let r = resolve_reg_backup_dir('W', Some('C'), "D:\\MyBackup\\", true);
        assert_eq!(r.store_rel.as_deref(), Some("\\Palingenesis\\RegBackup"));
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
        assert!(r.note.as_deref().unwrap_or("").contains("清空其他硬盘"));
        // 磁盘根目录也不允许直接当备份目录
        let r = resolve_reg_backup_dir('W', Some('C'), "D:\\", false);
        assert_eq!(r.absolute, "W:\\Palingenesis\\RegBackup");
    }

    #[test]
    fn resolved_backup_dir_is_reused_in_pe() {
        let mut opt = InstallOptions {
            reg_backup_dir: "D:\\MyBackup".into(),
            reg_backup_resolved: true,
            ..Default::default()
        };
        // 已解析的安全绝对路径不因 PE 存储盘符变化被重新判定/回退。
        assert_eq!(
            reg_backup_primary_ex('E', 'C', &opt, &mut |_| {}).0,
            "D:\\MyBackup"
        );
        // 存储分区相对路径仍跟随当前存储盘符。
        opt.reg_backup_store_rel = "\\Palingenesis\\RegBackup".into();
        assert_eq!(
            reg_backup_primary_ex('E', 'C', &opt, &mut |_| {}).0,
            "E:\\Palingenesis\\RegBackup"
        );
        // 未解析时才按当前盘符做安全判定。
        let fresh = InstallOptions::default();
        assert_eq!(
            reg_backup_primary_ex('E', 'C', &fresh, &mut |_| {}).0,
            "E:\\Palingenesis\\RegBackup"
        );
    }

    #[test]
    fn reg_backup_primary_reports_resolution_fallback() {
        // 选在目标分区 → 解析期自动回退到存储分区默认目录，需上报回退标志。
        let unsafe_pick = InstallOptions {
            reg_backup_dir: "C:\\Palingenesis\\RegBackup".into(),
            ..Default::default()
        };
        let (primary, fell_back) = reg_backup_primary_ex('E', 'C', &unsafe_pick, &mut |_| {});
        assert!(fell_back);
        assert_eq!(primary, "E:\\Palingenesis\\RegBackup");
        // 默认目录本身不触发回退。
        let (primary, fell_back) =
            reg_backup_primary_ex('E', 'C', &InstallOptions::default(), &mut |_| {});
        assert!(!fell_back);
        assert_eq!(primary, "E:\\Palingenesis\\RegBackup");
        assert_eq!(
            REG_FALLBACK_RUNTIME_MSG,
            "已自动回退到存储分区默认目录，正在写入离线注册表…"
        );
        assert!(!REG_FALLBACK_RUNTIME_MSG.contains("规则演示"));
    }

    #[cfg(windows)]
    #[test]
    fn backup_hive_file_notifies_only_when_falling_back_and_still_aborts_on_failure() {
        use std::cell::Cell;
        use std::rc::Rc;
        let root =
            std::env::temp_dir().join(format!("pal-options-fallback-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target_dir = root.join("target");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("SYSTEM"), b"hive-bytes").unwrap();
        let root_s = root.to_string_lossy().replace('/', "\\");
        let chars: Vec<char> = root_s.chars().collect();
        assert!(chars.len() > 3 && chars[1] == ':');
        let drive = chars[0].to_ascii_uppercase();
        let rel = format!("{}\\target\\SYSTEM", &root_s[3..]);

        // 1) 主目录不可写（用同名文件占位）→ 回退存储分区默认目录并实时通知。
        let blocked_primary = root.join("primary-blocked");
        std::fs::write(&blocked_primary, b"x").unwrap();
        let fallback_dir = root.join("fallback");
        let hits = Rc::new(Cell::new(0u32));
        let h = hits.clone();
        let plan = RegBackupPlan::new(
            blocked_primary.to_string_lossy().to_string(),
            fallback_dir.to_string_lossy().to_string(),
            Box::new(move || h.set(h.get() + 1)),
        );
        let mut logs = Vec::new();
        let r = backup_hive_file(drive, &rel, &plan, &mut |s| logs.push(s.to_string()));
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(hits.get(), 1);
        assert_eq!(
            std::fs::read(fallback_dir.join("SYSTEM")).unwrap(),
            b"hive-bytes"
        );
        assert!(logs
            .iter()
            .any(|l| l.contains("改用存储分区默认注册表备份目录")));

        // 2) 主目录和回退目录都不可写 → 仍中止写入，不静默继续。
        let blocked_fallback = root.join("fallback-blocked");
        std::fs::write(&blocked_fallback, b"x").unwrap();
        let plan = RegBackupPlan::new(
            blocked_primary.to_string_lossy().to_string(),
            blocked_fallback.to_string_lossy().to_string(),
            Box::new(|| {}),
        );
        let err = backup_hive_file(drive, &rel, &plan, &mut |_| {}).unwrap_err();
        assert!(err.contains("无法备份原注册表"), "{err}");
        assert!(err.contains("已中止写入"), "{err}");

        // 3) 备份目录就是 hive 原目录（会撞原名）→ 直接用安全回退目录并通知。
        let fallback_dir2 = root.join("fallback2");
        let hits2 = Rc::new(Cell::new(0u32));
        let h2 = hits2.clone();
        let plan = RegBackupPlan::new(
            target_dir.to_string_lossy().to_string(),
            fallback_dir2.to_string_lossy().to_string(),
            Box::new(move || h2.set(h2.get() + 1)),
        );
        let r = backup_hive_file(drive, &rel, &plan, &mut |_| {});
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(hits2.get(), 1);
        assert_eq!(
            std::fs::read(fallback_dir2.join("SYSTEM")).unwrap(),
            b"hive-bytes"
        );
        // 原 hive 未被改写。
        assert_eq!(
            std::fs::read(target_dir.join("SYSTEM")).unwrap(),
            b"hive-bytes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    fn temp_case(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pal-options-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 取 8.3 短路径；系统关闭短名时返回 `None`，测试跳过该项。
    #[cfg(windows)]
    fn short_path(p: &Path) -> Option<String> {
        use windows::core::PCWSTR;
        let w = wide(&p.to_string_lossy());
        let mut buf = [0u16; 1024];
        let n = unsafe {
            windows::Win32::Storage::FileSystem::GetShortPathNameW(
                PCWSTR(w.as_ptr()),
                Some(&mut buf),
            )
        };
        if n == 0 || n as usize >= buf.len() {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }

    /// 同路径等价写法（大小写、正反斜杠、`.`/`..`、`\\?\`、短名、硬链接）必须判为同一文件；
    /// 不同文件和不存在路径判为不同。
    #[cfg(windows)]
    #[test]
    fn same_windows_path_uses_file_identity_for_aliases() {
        let root = temp_case("path-id");
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let hive = config.join("SYSTEM");
        std::fs::write(&hive, b"hive-bytes").unwrap();

        let forward = hive.to_string_lossy().replace('\\', "/");
        assert!(same_windows_path(&hive, Path::new(&forward)).unwrap());
        let lower = hive.to_string_lossy().to_ascii_lowercase();
        assert!(same_windows_path(&hive, Path::new(&lower)).unwrap());
        assert!(same_windows_path(&hive, &config.join(".").join("SYSTEM")).unwrap());
        assert!(
            same_windows_path(&hive, &config.join("..").join("config").join("SYSTEM")).unwrap()
        );
        let verbatim = format!("\\\\?\\{}", hive.to_string_lossy());
        assert!(same_windows_path(&hive, Path::new(&verbatim)).unwrap());
        if let Some(short) = short_path(&hive) {
            assert!(same_windows_path(&hive, Path::new(&short)).unwrap());
        }

        // 硬链接是同一文件的另一个目录项，必须按文件身份识别为相同。
        let hard = root.join("SYSTEM.hardlink");
        std::fs::hard_link(&hive, &hard).unwrap();
        assert!(same_windows_path(&hive, &hard).unwrap());
        assert!(same_windows_path(&hard, Path::new(&verbatim)).unwrap());

        let other = root.join("OTHER");
        std::fs::write(&other, b"other").unwrap();
        assert!(!same_windows_path(&hive, &other).unwrap());
        assert!(!same_windows_path(&hive, &root.join("MISSING")).unwrap());
        // 目录也能取文件身份，且绝不与文件混淆。
        assert!(same_windows_path(&config, &config.join(".")).unwrap());
        assert!(!same_windows_path(&config, &hive).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 已有 bak 存在但其实是源 hive（硬链接、同目录、`\\?\` 别名）时必须拒绝，
    /// 不能把它当作已有备份跳过，也不能改动源文件。
    #[cfg(windows)]
    #[test]
    fn backup_hive_once_rejects_existing_backup_that_is_the_source() {
        let root = temp_case("hive-same");
        let target_dir = root.join("target");
        std::fs::create_dir_all(&target_dir).unwrap();
        let src_path = target_dir.join("SYSTEM");
        std::fs::write(&src_path, b"hive-bytes").unwrap();
        let src = src_path.to_string_lossy().to_string();

        let mut logs = Vec::new();
        let r = backup_hive_once(&src, "SYSTEM", &target_dir, &mut |s| {
            logs.push(s.to_string())
        });
        assert!(r.is_err(), "{r:?}");
        assert!(logs.iter().any(|l| l.contains("同一文件")), "{logs:?}");
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");

        // `\\?\` 前缀的目录别名同样识别为源文件。
        let verbatim_dir = PathBuf::from(format!("\\\\?\\{}", target_dir.to_string_lossy()));
        let r = backup_hive_once(&src, "SYSTEM", &verbatim_dir, &mut |_| {});
        assert!(r.is_err(), "{r:?}");
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");

        // 备份目录里的 SYSTEM 是源 hive 的硬链接：不是有效备份。
        let backup_dir = root.join("backup-hardlink");
        std::fs::create_dir_all(&backup_dir).unwrap();
        let hard = backup_dir.join("SYSTEM");
        std::fs::hard_link(&src_path, &hard).unwrap();
        let r = backup_hive_once(&src, "SYSTEM", &backup_dir, &mut |_| {});
        assert!(r.is_err(), "{r:?}");
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 正常复制备份成功；已有合法备份不覆盖；目标不是文件或路径非法时失败。
    #[cfg(windows)]
    #[test]
    fn backup_hive_once_copies_new_backup_and_preserves_existing_one() {
        let root = temp_case("hive-copy");
        let target_dir = root.join("target");
        let backup_dir = root.join("backup");
        std::fs::create_dir_all(&target_dir).unwrap();
        let src_path = target_dir.join("SYSTEM");
        std::fs::write(&src_path, b"hive-bytes").unwrap();
        let src = src_path.to_string_lossy().to_string();

        backup_hive_once(&src, "SYSTEM", &backup_dir, &mut |_| {}).unwrap();
        assert_eq!(
            std::fs::read(backup_dir.join("SYSTEM")).unwrap(),
            b"hive-bytes"
        );
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");

        std::fs::write(backup_dir.join("SYSTEM"), b"older-backup").unwrap();
        backup_hive_once(&src, "SYSTEM", &backup_dir, &mut |_| {}).unwrap();
        assert_eq!(
            std::fs::read(backup_dir.join("SYSTEM")).unwrap(),
            b"older-backup"
        );
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");

        // 目标是目录：不能当作已有备份直接跳过。
        let dir_target = root.join("backup-as-dir");
        std::fs::create_dir_all(dir_target.join("SYSTEM")).unwrap();
        let err = backup_hive_once(&src, "SYSTEM", &dir_target, &mut |_| {}).unwrap_err();
        assert!(err.contains("不是文件"), "{err}");

        // 非法路径取不到文件身份 → fail closed 返回 Err。
        let bad_dir = root.join("bad*dir");
        let r = backup_hive_once(&src, "SYSTEM", &bad_dir, &mut |_| {});
        assert!(r.is_err(), "{r:?}");
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 主目录通过 `\\?\` / `.` 别名指向源 hive 所在目录时必须改用安全回退目录；
    /// 回退目录也不安全（与源目录相同）时返回 Err，原 hive 不被改动。
    #[cfg(windows)]
    #[test]
    fn backup_hive_file_rejects_alias_of_source_dir() {
        use std::cell::Cell;
        use std::rc::Rc;
        let root = temp_case("hive-alias");
        let target_dir = root.join("target");
        std::fs::create_dir_all(&target_dir).unwrap();
        let src_path = target_dir.join("SYSTEM");
        std::fs::write(&src_path, b"hive-bytes").unwrap();
        let root_s = root.to_string_lossy().replace('/', "\\");
        let chars: Vec<char> = root_s.chars().collect();
        assert!(chars.len() > 3 && chars[1] == ':');
        let drive = chars[0].to_ascii_uppercase();
        let rel = format!("{}\\target\\SYSTEM", &root_s[3..]);

        let alias_primary = format!("\\\\?\\{}\\TARGET\\.", root_s);
        let fallback_dir = root.join("fallback-alias");
        let hits = Rc::new(Cell::new(0u32));
        let h = hits.clone();
        let plan = RegBackupPlan::new(
            alias_primary,
            fallback_dir.to_string_lossy().to_string(),
            Box::new(move || h.set(h.get() + 1)),
        );
        let r = backup_hive_file(drive, &rel, &plan, &mut |_| {});
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(hits.get(), 1);
        assert_eq!(
            std::fs::read(fallback_dir.join("SYSTEM")).unwrap(),
            b"hive-bytes"
        );
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");

        // 主目录和回退目录都指向源目录：必须失败，不能继续 Mod hive。
        let same_dir = target_dir.to_string_lossy().to_string();
        let plan = RegBackupPlan::new(same_dir.clone(), same_dir, Box::new(|| {}));
        let err = backup_hive_file(drive, &rel, &plan, &mut |_| {}).unwrap_err();
        assert!(err.contains("无法备份原注册表"), "{err}");
        assert_eq!(std::fs::read(&src_path).unwrap(), b"hive-bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unattend_contains_escaped_account_and_computer_name() {
        let opt = InstallOptions {
            unattended: true,
            computer_name: "PC-01".into(),
            username: "Admin<&>".into(),
            password: "p<w".into(),
            ..Default::default()
        };
        let xml = build_unattend("amd64", &opt).unwrap();
        assert!(xml.contains("<ComputerName>PC-01</ComputerName>"));
        assert!(xml.contains("Admin&lt;&amp;&gt;"));
        assert!(xml.contains("<AutoLogon>"));
        assert!(xml.contains("<FirstLogonCommands>"));
        assert!(xml.contains("DefaultPassword"));
        assert!(!xml.contains("Admin<&>"));
    }

    #[test]
    fn computer_name_and_username_validation() {
        assert!(validate_computer_name("").is_ok());
        assert!(validate_computer_name("PC-01").is_ok());
        assert!(validate_computer_name("abcdefghijklmno").is_ok());
        assert!(validate_computer_name("abcdefghijklmnop").is_err());
        assert!(validate_computer_name("PC/01").is_err());
        assert!(validate_computer_name("123456").is_err());
        assert!(validate_username("").is_ok());
        assert!(validate_username("Admin 01").is_ok());
        assert!(validate_username("abcdefghijklmnopqrst").is_ok());
        assert!(validate_username("abcdefghijklmnopqrstu").is_err());
        assert!(validate_username("a/b").is_err());
        assert!(validate_username("user@host").is_err());
        assert!(validate_username("user.").is_err());
    }

    #[test]
    fn control_set_name_follows_select_current() {
        assert_eq!(control_set_name(Some(2)), "ControlSet002");
        assert_eq!(control_set_name(Some(1)), "ControlSet001");
        assert_eq!(control_set_name(None), "ControlSet001");
        assert_eq!(control_set_name(Some(0)), "ControlSet001");
        assert_eq!(control_set_name(Some(1000)), "ControlSet001");
    }

    #[test]
    fn clearable_other_disks_excludes_protected_disks() {
        use crate::hw::{DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};
        let mk_part = |letter: Option<char>| PartInfo {
            kind: PartKind::Data,
            letter,
            fs: Some("NTFS".into()),
            ..Default::default()
        };
        let snap = Snapshot {
            disks: vec![
                DiskInfo {
                    index: 0,
                    size: 1000,
                    style: PartStyle::Gpt,
                    ..Default::default()
                },
                DiskInfo {
                    index: 1,
                    size: 1000,
                    style: PartStyle::Gpt,
                    removable: true,
                    ..Default::default()
                },
                DiskInfo {
                    index: 2,
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![mk_part(Some('W'))],
                    ..Default::default()
                },
                DiskInfo {
                    index: 3,
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![mk_part(Some('D'))],
                    ..Default::default()
                },
                DiskInfo {
                    index: 4,
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![mk_part(None)],
                    ..Default::default()
                },
                // 含 Linux 外部系统分区的磁盘：G9 也不能整盘清空。
                DiskInfo {
                    index: 5,
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![PartInfo {
                        kind: PartKind::Other,
                        foreign: true,
                        fs: Some("ext4".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                // USB 外置硬盘通常 RemovableMedia=false，但总线是 USB，也必须保护。
                DiskInfo {
                    index: 6,
                    size: 1000,
                    style: PartStyle::Gpt,
                    bus: crate::hw::BusKind::Usb,
                    parts: vec![mk_part(Some('H'))],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // 磁盘 4 是无盘符隐藏数据分区：不能确认是普通数据盘，按保护处理。
        let ids = clearable_other_disks(&snap, Some('W'), 0, Some('X'), Some('C'));
        assert_eq!(ids, vec![3]);
    }

    #[cfg(windows)]
    #[test]
    fn reg_mapping_covers_standard_hives() {
        use windows::Win32::System::Registry::REG_DWORD;
        assert_eq!(
            map_reg_path("HKEY_LOCAL_MACHINE\\SOFTWARE\\Policies"),
            Some(("SOFTWARE", "Policies".to_string()))
        );
        assert_eq!(
            map_reg_path("HKCU\\Software\\Test"),
            Some(("DEFAULT_USER", "Software\\Test".to_string()))
        );
        assert_eq!(
            map_reg_path("HKEY_CLASSES_ROOT\\.txt"),
            Some(("SOFTWARE", "Classes\\.txt".to_string()))
        );
        let ops = parse_reg_text(
            "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\Pal]\r\n\"A\"=dword:00000001\r\n\"B\"=\"x\"\r\n",
            &mut |_| {},
        );
        let list = ops.get("DEFAULT_USER").unwrap();
        assert_eq!(list.len(), 2);
        let _ = REG_DWORD;
        assert_eq!(
            map_reg_path("HKLM\\SOFTWARE\\Policies"),
            Some(("SOFTWARE", "Policies".to_string()))
        );
        assert_eq!(
            map_reg_path("HKCR\\.txt"),
            Some(("SOFTWARE", "Classes\\.txt".to_string()))
        );
        assert_eq!(map_reg_path("HKLM\\BCD00000000\\Objects"), None);
    }

    #[cfg(windows)]
    #[test]
    fn reg_parser_handles_escapes_quoted_names_and_types() {
        use windows::Win32::System::Registry::{REG_BINARY, REG_DWORD, REG_QWORD};
        assert_eq!(reg_unescape(r#"a\"b\\c"#), r#"a"b\c"#);
        let (name, rhs) = split_reg_assignment(r#""a=b"="v""#).unwrap();
        assert_eq!(name.as_deref(), Some("a=b"));
        assert_eq!(rhs, r#""v""#);

        let text = concat!(
            "Windows Registry Editor Version 5.00\r\n\r\n",
            "[HKLM\\SOFTWARE\\Pal]\r\n",
            "\"D\"=DWORD:0000002a\r\n",
            "\"Bad\"=dword:xxxx\r\n",
            "\"H4\"=hex(4):01,02,03,04\r\n",
            "\"Bin\"=hex:01,zz,03\r\n",
            "\"Bin2\"=hex:01,03\r\n",
            "\"Q\"=hex(b):01,00,00,00,00,00,00,00\r\n",
            "\"QBad\"=hex(b):01,02\r\n",
            "\"a=b\"=\"x\\\"y\\\\z\"\r\n",
            "\"Del\"=-\r\n",
        );
        let mut logs = Vec::new();
        let ops = parse_reg_text(text, &mut |s| logs.push(s.to_string()));
        let list = ops.get("SOFTWARE").unwrap();
        assert_eq!(list.len(), 6, "logs: {logs:?}");
        let types: Vec<_> = list
            .iter()
            .filter_map(|op| match op {
                RegOp::Set { ty, data, .. } => Some((*ty, data.len())),
                _ => None,
            })
            .collect();
        assert!(types.contains(&(REG_DWORD, 4)));
        assert!(types.contains(&(REG_BINARY, 2)));
        assert!(types.contains(&(REG_QWORD, 8)));
        let has_escaped_value = list.iter().any(|op| match op {
            RegOp::Set { name, data, ty, .. } => {
                name.as_deref() == Some("a=b")
                    && *ty == windows::Win32::System::Registry::REG_SZ
                    && data.len() == 12
            }
            _ => false,
        });
        assert!(has_escaped_value);
        assert!(list
            .iter()
            .any(|op| matches!(op, RegOp::DeleteValue { name: Some(n), .. } if n == "Del")));
        assert!(logs.iter().any(|l| l.contains("非法 dword")));
        assert!(logs.iter().any(|l| l.contains("非法 hex 值")));
        assert!(logs.iter().any(|l| l.contains("长度不是 8")));
    }

    #[cfg(windows)]
    #[test]
    fn decode_reg_text_strips_bom_and_decodes_utf16() {
        let utf8 = [0xEF, 0xBB, 0xBF, b'W', b'i', b'n'];
        assert_eq!(decode_reg_text(&utf8), "Win");
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "Win".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_reg_text(&utf16), "Win");
    }

    #[cfg(windows)]
    #[test]
    fn reg_parse_report_counts_rejected_entries_but_ignores_header_and_comments() {
        // 头部、注释、空行、合法值不是错误：合法文件 rejected 为空。
        let clean = concat!(
            "Windows Registry Editor Version 5.00\r\n\r\n",
            "; 注释\r\n",
            "[HKCU\\Software\\Pal]\r\n",
            "\"A\"=\"x\"\r\n",
        );
        let ok = parse_reg_text_report(clean);
        assert!(ok.rejected.is_empty(), "{:?}", ok.rejected);
        assert_eq!(ok.ops.get("DEFAULT_USER").map(|v| v.len()), Some(1));

        // 不支持根键、非法 dword、无法识别的类型、无法解析的行都要进入 rejected（带位置）。
        let bad = concat!(
            "Windows Registry Editor Version 5.00\r\n",
            "[HKLM\\SOFTWARE\\Pal]\r\n",
            "\"Good\"=dword:00000001\r\n",
            "\"BadDword\"=dword:xxxx\r\n",
            "\"BadType\"=hex(1):01\r\n",
            "garbage-line\r\n",
            "[-HKLM\\HARDWARE\\ACPI]\r\n",
            "[HKLM\\HARDWARE\\ACPI]\r\n",
            "\"Ignored\"=\"v\"\r\n",
            "[-HKCU\\Software\\Pal]\r\n",
        );
        let report = parse_reg_text_report(bad);
        assert_eq!(report.ops.get("SOFTWARE").map(|v| v.len()), Some(1));
        assert_eq!(report.ops.get("DEFAULT_USER").map(|v| v.len()), Some(1));
        assert_eq!(report.rejected.len(), 5, "{:?}", report.rejected);
        assert!(report
            .rejected
            .iter()
            .any(|m| m.contains("BadDword") && m.contains("非法 dword")));
        assert!(report
            .rejected
            .iter()
            .any(|m| m.contains("BadType") && m.contains("无法识别")));
        assert!(report.rejected.iter().any(|m| m.contains("garbage-line")));
        assert!(report
            .rejected
            .iter()
            .any(|m| m.contains("HARDWARE") && m.contains("不支持的根键")));
        // 不支持根键下的值行不重复计数（根键本身已计一次，删除段也计一次）。
        assert!(!report.rejected.iter().any(|m| m.contains("Ignored")));

        // parse_reg_text 兼容入口仍把拒绝原因写日志。
        let mut logs = Vec::new();
        let _ = parse_reg_text(bad, &mut |s| logs.push(s.to_string()));
        assert!(logs
            .iter()
            .any(|l| l.contains("BadDword") && l.contains("非法 dword")));
    }

    #[cfg(windows)]
    #[test]
    fn apply_reg_file_rejects_missing_and_unsupported_before_touching_hives() {
        let dir = std::env::temp_dir().join(format!("pal-options-reg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let plan = RegBackupPlan::new("Z:\\bk".into(), "Z:\\fb".into(), Box::new(|| {}));
        let mut logs = Vec::new();
        let mut log = |s: &str| logs.push(s.to_string());

        // 读取缺失文件直接 Err（含路径）。
        let missing = dir.join("nope.reg");
        let e = apply_reg_file('Z', &missing.to_string_lossy(), &plan, &mut log).unwrap_err();
        assert!(e.contains("nope.reg"), "{e}");
        assert!(e.contains("读取"), "{e}");

        // 含不支持根键的 .reg：在加载/修改任何 hive 前 Err，带文件名与条目。
        let bad_root = dir.join("badroot.reg");
        std::fs::write(
            &bad_root,
            concat!(
                "Windows Registry Editor Version 5.00\r\n",
                "[HKLM\\HARDWARE\\ACPI]\r\n\"X\"=\"v\"\r\n",
                "[HKLM\\SOFTWARE\\Pal]\r\n\"A\"=dword:00000001\r\n",
            ),
        )
        .unwrap();
        let e = apply_reg_file('Z', &bad_root.to_string_lossy(), &plan, &mut log).unwrap_err();
        assert!(e.contains("badroot.reg"), "{e}");
        assert!(e.contains("HARDWARE") && e.contains("不支持"), "{e}");
        assert!(e.contains("1 条"), "{e}");
        assert!(!e.contains("找不到离线 hive"), "应在加载 hive 前拒绝: {e}");

        // 合法根键但值非法：同样解析期拒绝，带键名与值名。
        let bad_value = dir.join("badvalue.reg");
        std::fs::write(
            &bad_value,
            concat!(
                "Windows Registry Editor Version 5.00\r\n",
                "[HKLM\\SOFTWARE\\Pal]\r\n\"BadDword\"=dword:xxxx\r\n",
            ),
        )
        .unwrap();
        let e = apply_reg_file('Z', &bad_value.to_string_lossy(), &plan, &mut log).unwrap_err();
        assert!(e.contains("badvalue.reg") && e.contains("BadDword"), "{e}");
        assert!(e.contains("非法 dword"), "{e}");
        assert!(!e.contains("找不到离线 hive"), "应在加载 hive 前拒绝: {e}");

        // 只有头/注释的空 .reg 是合法可忽略内容：不报错、不加载 hive。
        let empty = dir.join("empty.reg");
        std::fs::write(
            &empty,
            "Windows Registry Editor Version 5.00\r\n; 无内容\r\n",
        )
        .unwrap();
        assert!(apply_reg_file('Z', &empty.to_string_lossy(), &plan, &mut log).is_ok());
        assert!(
            logs.iter().any(|l| l.contains("没有可应用的项")),
            "{logs:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn reg_apply_failures_are_counted_and_reported_with_file_and_keys() {
        use windows::Win32::System::Registry::REG_SZ;
        let mut failed: Vec<String> = Vec::new();
        let mut logs: Vec<String> = Vec::new();
        let ops = vec![
            RegOp::DeleteKey("KeyA".into()),
            RegOp::DeleteValue {
                key: "KeyB".into(),
                name: Some("ValB".into()),
            },
            RegOp::Set {
                key: "KeyC".into(),
                name: Some("ValC".into()),
                ty: REG_SZ,
                data: vec![],
            },
            RegOp::Set {
                key: "KeyD".into(),
                name: None,
                ty: REG_SZ,
                data: vec![],
            },
        ];
        let mut seen = 0usize;
        let applied = run_reg_ops(
            "C:\\payload\\bad.reg",
            "SOFTWARE",
            ops,
            &mut failed,
            |op| {
                seen += 1;
                match op {
                    RegOp::DeleteValue { key, .. } if key == "KeyB" => Err("模拟删除失败".into()),
                    RegOp::Set { key, .. } if key == "KeyC" => Err("模拟写入失败".into()),
                    _ => Ok(()),
                }
            },
            &mut |s| logs.push(s.to_string()),
        );
        // 单条失败不静默、也不中断其余操作：4 条都尝试，2 成功 2 失败。
        assert_eq!(seen, 4);
        assert_eq!(applied, 2);
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(
            failed[0].contains("删除值失败") && failed[0].contains("SOFTWARE\\KeyB\\ValB"),
            "{failed:?}"
        );
        assert!(
            failed[1].contains("写入失败") && failed[1].contains("SOFTWARE\\KeyC\\ValC"),
            "{failed:?}"
        );
        assert!(logs
            .iter()
            .any(|l| l.contains("bad.reg") && l.contains("KeyB")));
        let tally = RegApplyTally { applied, failed };
        let e = tally.finish("C:\\payload\\bad.reg").unwrap_err();
        assert!(e.contains("C:\\payload\\bad.reg"), "{e}");
        assert!(e.contains("2 项失败 / 2 项成功"), "{e}");
        assert!(e.contains("SOFTWARE\\KeyB\\ValB"), "{e}");
        assert!(e.contains("SOFTWARE\\KeyC\\ValC"), "{e}");

        // 全部成功：finish 为 Ok，不产生 false positive。
        let mut ok_failed: Vec<String> = Vec::new();
        let mut ok_logs: Vec<String> = Vec::new();
        let n = run_reg_ops(
            "C:\\payload\\ok.reg",
            "SOFTWARE",
            vec![RegOp::DeleteKey("KeyA".into())],
            &mut ok_failed,
            |_| Ok(()),
            &mut |s| ok_logs.push(s.to_string()),
        );
        assert_eq!(n, 1);
        let ok_tally = RegApplyTally {
            applied: n,
            failed: ok_failed,
        };
        assert!(ok_tally.finish("C:\\payload\\ok.reg").is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn missing_reg_files_are_errors_not_silently_skipped() {
        let dir = std::env::temp_dir().join(format!("pal-options-regpaths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.reg");
        std::fs::write(&good, b"Windows Registry Editor Version 5.00\r\n").unwrap();
        let good_s = good.to_string_lossy().to_string();
        let missing = dir.join("missing.reg");
        let missing_s = missing.to_string_lossy().to_string();

        // 空白条目与 stage_assets 一致：忽略，不算缺失。
        assert_eq!(reg_file_for_apply('Z', "").unwrap(), None);
        assert_eq!(reg_file_for_apply('Z', "  \t").unwrap(), None);
        #[cfg(windows)]
        {
            // 存在的文件返回原路径；不存在返回带路径的 Err。
            assert_eq!(
                reg_file_for_apply('Z', &good_s).unwrap().as_deref(),
                Some(good_s.as_str())
            );
            let e = reg_file_for_apply('Z', &missing_s).unwrap_err();
            assert!(e.contains("missing.reg"), "{e}");
            assert!(e.contains("找不到注册表文件"), "{e}");
        }

        // 最终入口：apply_offline 对缺失 .reg 必须 Err（不是无效的两个空步骤后 Ok）。
        #[cfg(windows)]
        {
            let mut task = crate::deploy::Task::default();
            task.install.reg_files = vec![missing_s.clone()];
            let e = apply_offline('Z', 'Z', &task, &mut |_| {}).unwrap_err();
            assert!(e.contains("missing.reg"), "{e}");
            assert!(e.contains("找不到注册表文件"), "{e}");
            // 空白条目仍合法（与 stage_assets 的 continue 一致）。
            let mut blank = crate::deploy::Task::default();
            blank.install.reg_files = vec!["   ".into()];
            assert!(apply_offline('Z', 'Z', &blank, &mut |_| {}).is_ok());
        }

        // staging：任务里已经写成暂存路径但文件在存储分区上不存在 → staging 即 Err。
        let drive = std::env::temp_dir()
            .to_string_lossy()
            .chars()
            .next()
            .unwrap()
            .to_ascii_uppercase();
        let staged = format!(
            "{drive}:\\Palingenesis\\payload\\reg\\__pal_missing_{}.reg",
            std::process::id()
        );
        if !Path::new(&staged).exists() {
            let mut task = crate::deploy::Task::default();
            task.install.reg_files = vec![staged.clone()];
            let e = stage_assets(drive, &mut task, &mut |_| {}).unwrap_err();
            assert!(e.contains("找不到已暂存的注册表文件"), "{e}");
            assert!(e.contains("__pal_missing"), "{e}");
            assert_eq!(task.install.reg_files, vec![staged]);
        }
        // 普通（未暂存）源文件缺失：原有 staging Err 保留。
        let mut task = crate::deploy::Task::default();
        task.install.reg_files = vec![missing_s.clone()];
        let e = stage_assets('Z', &mut task, &mut |_| {}).unwrap_err();
        assert!(e.contains("找不到注册表文件"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_args_matches_windows_quoting_rules() {
        assert_eq!(split_args("").unwrap(), Vec::<String>::new());
        assert_eq!(split_args("   ").unwrap(), Vec::<String>::new());
        assert_eq!(split_args("a b c").unwrap(), ["a", "b", "c"]);
        assert_eq!(
            split_args(r#""C:\Program Files\app.exe" --flag value"#).unwrap(),
            [r"C:\Program Files\app.exe", "--flag", "value"]
        );
        // P2-14：成对空引号必须保留为空参数，不能被当成不存在。
        assert_eq!(
            split_args(r#""" "x y" "" z"#).unwrap(),
            ["", "x y", "", "z"]
        );
        assert_eq!(split_args(r#"a "" b"#).unwrap(), ["a", "", "b"]);
        // 2n 个反斜杠 + 引号：n 个反斜杠并切换引号；2n+1 个：n 个反斜杠 + 字面量引号。
        assert_eq!(split_args(r#""a\\" b"#).unwrap(), [r#"a\"#, "b"]);
        assert_eq!(split_args(r#""a\\b""#).unwrap(), [r#"a\\b"#]);
        assert_eq!(split_args(r#""a\\\"b""#).unwrap(), [r#"a\"b"#]);
        assert_eq!(split_args(r#""a\"b""#).unwrap(), [r#"a"b"#]);
        assert_eq!(split_args(r#"path\to\file"#).unwrap(), [r#"path\to\file"#]);
        // 未闭合引号（包括以反斜杠转义的结尾引号）返回 Err，不能静默吞掉引号。
        assert!(split_args(r#"echo "unterminated"#).is_err());
        assert!(split_args(r#""abc\""#).is_err());
        assert_eq!(
            split_args(r#"echo "unterminated"#).unwrap_err(),
            "参数中的双引号没有闭合"
        );
        // 旧行为对普通参数保持兼容。
        assert_eq!(
            split_args("--name \"hello world\" --flag").unwrap(),
            ["--name", "hello world", "--flag"]
        );
    }

    #[test]
    fn diskpart_zero_exit_errors_are_detected() {
        assert!(diskpart_succeeded(0, "DiskPart successfully cleaned the disk.\r\n").is_ok());
        assert!(diskpart_succeeded(0, "已成功清除磁盘。\r\n").is_ok());
        let zh = diskpart_succeeded(
            0,
            "DiskPart 遇到错误: 指定的磁盘不存在。\r\n有关详细信息，请参阅系统事件日志。\r\n",
        )
        .unwrap_err();
        assert!(zh.contains("退出码 0") && zh.contains("报告错误"), "{zh}");
        let en = diskpart_succeeded(
            0,
            "DiskPart has encountered an error: The system cannot find the file specified.\r\nSee the System Event Log for more information.\r\n",
        )
        .unwrap_err();
        assert!(en.contains("报告错误"), "{en}");
        let vds = diskpart_succeeded(0, "虚拟磁盘服务错误: 拒绝访问。\r\n").unwrap_err();
        assert!(
            vds.contains("虚拟磁盘服务错误") || vds.contains("拒绝访问"),
            "{vds}"
        );
        assert!(diskpart_succeeded(1, "whatever")
            .unwrap_err()
            .contains("退出码 1"));
        assert!(diskpart_succeeded(0, "  ")
            .unwrap_err()
            .contains("没有任何输出"));
    }

    #[test]
    fn g9_temp_script_is_exclusive_random_and_removed_on_all_paths() {
        let a = TempScriptFile::create("pal-g9-test", "select disk 99\r\nclean\r\n").unwrap();
        let b = TempScriptFile::create("pal-g9-test", "x").unwrap();
        assert_ne!(a.path(), b.path(), "临时脚本名不能固定/可预测");
        let name = a.path().file_name().unwrap().to_string_lossy().to_string();
        assert!(
            name.starts_with("pal-g9-test-") && name.ends_with(".txt"),
            "{name}"
        );
        assert_eq!(
            std::fs::read_to_string(a.path()).unwrap(),
            "select disk 99\r\nclean\r\n"
        );
        let a_path = a.path().to_path_buf();
        drop(a);
        assert!(!a_path.exists(), "离开作用域必须清理临时脚本");
        drop(b);

        // 闭包返回 Err：仍然清理，且错误原样返回。
        let mut seen: Option<PathBuf> = None;
        let r: Result<(), String> = with_temp_script("pal-g9-test", "x", |p| {
            seen = Some(p.to_path_buf());
            assert!(p.is_file());
            Err("模拟 diskpart 失败".into())
        });
        let path = seen.unwrap();
        assert!(r.unwrap_err().contains("模拟 diskpart 失败"));
        assert!(!path.exists(), "失败路径也必须删除临时脚本");

        // 正常路径也删除。
        let mut seen2: Option<PathBuf> = None;
        with_temp_script("pal-g9-test", "x", |p| {
            seen2 = Some(p.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert!(!seen2.unwrap().exists(), "成功路径必须删除临时脚本");
    }

    #[test]
    fn password_seal_roundtrip_consumes_and_cleans_secret_file() {
        let dir = std::env::temp_dir().join(format!("pal-options-secret-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("payload").join("pal-login.secret");
        let pw = "P@ss<&\u{4e2d}文 ";

        let acl_ok = seal_password_at(&path, pw).unwrap();
        // 当前测试文件系统若是 NTFS 应成功收紧；exFAT 等不支持 ACL 时只告警不失败。
        let _ = acl_ok;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), pw);
        // 模拟 seal_install_password 的契约：Task 里的 password 清空后序列化结果不得出现密码。
        let mut task = crate::deploy::Task {
            install: InstallOptions {
                username: "Alice".into(),
                password: pw.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(serde_json::to_string(&task).unwrap().contains(pw));
        task.install.password.clear(); // seal_install_password 在写入暂存文件后执行这一步
        let json = serde_json::to_string(&task).unwrap();
        assert!(!json.contains(pw), "task.json 序列化结果仍含密码");
        assert!(!json.contains("P@ss"), "{json}");
        // 重复暂存：覆盖旧文件且仍然只有一份。
        seal_password_at(&path, "new-secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new-secret");

        let got = take_staged_password_at(&path).unwrap();
        assert_eq!(got.as_deref(), Some("new-secret"));
        assert!(!path.exists(), "读取消费后必须立即删除暂存文件");
        assert_eq!(
            take_staged_password_at(&path).unwrap(),
            None,
            "重复调用幂等"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redaction_removes_password_and_xml_escaped_form_from_logs_and_errors() {
        let pw = "p<w&\"secret";
        let escaped = xml_escape(pw);
        let line = format!("state debug: password={pw} xml={escaped} other=ok");
        let out = redact_password_text(&line, pw);
        assert!(!out.contains(pw), "raw password leaked: {out}");
        assert!(!out.contains(&escaped), "escaped password leaked: {out}");
        assert!(out.contains("[已隐藏]"));
        assert!(out.contains("other=ok"));
        // 空密码不替换任何字符（不要把空串替换成满屏占位符）。
        assert_eq!(redact_password_text("abc", ""), "abc");
        // 通用 helper 也能脱敏任意来源的秘密。
        assert_eq!(
            crate::redact_secret("a token=XYZ b", "XYZ"),
            "a token=[已隐藏] b"
        );
    }

    #[test]
    fn unattended_xml_matches_winntsetup_template_for_administrator() {
        let opt = InstallOptions {
            unattended: true,
            ..Default::default()
        };
        assert!(!opt.is_empty(), "无人值守本身就是要生效的高级选项");
        let xml = build_unattend("amd64", &opt).unwrap();
        assert!(xml.contains("<settings pass=\"oobeSystem\">"));
        assert!(xml.contains("<OOBE>"));
        assert!(xml.contains("<NetworkLocation>Home</NetworkLocation>"));
        assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
        assert!(xml.contains("<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"));
        assert!(xml.contains("<SkipMachineOOBE>true</SkipMachineOOBE>"));
        assert!(xml.contains("<SkipUserOOBE>true</SkipUserOOBE>"));
        assert!(!xml.contains("HideOnlineAccountScreens"));
        assert!(!xml.contains("HideLocalAccountScreen"));
        assert!(!xml.contains("ProtectYourPC"));
        assert!(!xml.contains("OEMRegistrationScreen"));
        assert!(!xml.contains("Microsoft-Windows-International-Core"));
        assert!(!xml.contains("<TimeZone>"));
        // WinNTSetup 模板：Administrator 也走统一的 LocalAccounts，不再使用专用分支。
        assert!(xml.contains("<LocalAccounts>"));
        assert!(xml.contains("<Name>Administrator</Name>"));
        assert!(xml.contains("<Group>Administrators</Group>"));
        assert!(xml.contains("<AdministratorPassword>"));
        // 一次性 AutoLogon，绝不出现 Windows 10 会判无效的 LogonCount=0。
        assert!(xml.contains("<AutoLogon>"));
        assert!(xml.contains("<LogonCount>1</LogonCount>"));
        assert!(!xml.contains("<LogonCount>0</LogonCount>"));
        assert!(!xml.contains("<PlainText>false</PlainText>"));
        assert!(xml.contains("<FirstLogonCommands>"));
        assert!(xml.contains(POSTBOOT_UNATTEND_MARKER));
        assert!(xml.contains("Microsoft-Windows-Deployment"));
        assert!(xml.contains("RunSynchronousCommand"));
        assert!(xml.contains("bootstrap.cmd"));
        assert!(xml.contains("net accounts /maxpwage:unlimited"));
        assert!(xml.contains("清除自动登录"));
        assert!(xml.contains("unattend.xml"));
        assert!(
            xml.contains("unattended-ok.txt"),
            "首次登录清理后必须写成功标记"
        );

        assert!(
            build_unattend(
                "amd64",
                &InstallOptions {
                    username: "Alice".into(),
                    ..Default::default()
                }
            )
            .is_none(),
            "未开启无人值守时不生成答案文件"
        );
    }

    #[test]
    fn unattended_custom_account_uses_same_winntsetup_template() {
        let base = InstallOptions {
            unattended: true,
            computer_name: "PC-01".into(),
            username: "Alice".into(),
            password: "pw".into(),
            ..Default::default()
        };
        let xml = build_unattend("amd64", &base).unwrap();
        assert!(xml.contains("<LocalAccount wcm:action=\"add\">"));
        assert!(xml.contains("<Name>Alice</Name>"));
        assert!(xml.contains("<Username>Alice</Username>"));
        assert!(xml.contains("<AutoLogon>"));
        assert!(xml.contains("<LogonCount>1</LogonCount>"));
        assert!(xml.contains("<SkipMachineOOBE>true</SkipMachineOOBE>"));
        // 不再生成国际化/时区，避免宿主时区影响目标系统。
        assert!(!xml.contains("<TimeZone>"));
        assert!(!xml.contains("Microsoft-Windows-International-Core"));
        assert!(xml.contains("<ComputerName>PC-01</ComputerName>"));
        assert!(xml.contains("<AutoLogon>"));
    }

    #[test]
    fn unattended_administrator_password_matches_local_account() {
        let opt = InstallOptions {
            unattended: true,
            username: "Administrator".into(),
            password: "Adm1n!".into(),
            ..Default::default()
        };
        let xml = build_unattend("amd64", &opt).unwrap();
        assert!(xml.contains("<AdministratorPassword>\n          <Value>Adm1n!</Value>"));
        assert_eq!(
            xml.matches("Adm1n!").count(),
            3,
            "LocalAccount / AdministratorPassword / AutoLogon 三处一致"
        );
    }

    #[test]
    fn legacy_task_without_unattended_no_longer_generates_answer_file() {
        let opt: InstallOptions =
            serde_json::from_str(r#"{"computer_name":"OLD","username":"Alice","password":"pw"}"#)
                .unwrap();
        assert!(!opt.unattended);
        assert!(build_unattend("amd64", &opt).is_none());
    }

    #[test]
    fn unattended_normalization_forces_skip_nro_off_and_fills_administrator() {
        let mut opt = InstallOptions {
            unattended: true,
            bypass_nro: true,
            ..Default::default()
        };
        opt.normalize_unattended();
        assert!(!opt.bypass_nro, "无人值守与跳过联网互斥：无人值守优先");
        assert_eq!(opt.username, "Administrator");
        assert_eq!(opt.effective_username(), "Administrator");

        let mut old = InstallOptions {
            bypass_nro: true,
            username: "Alice".into(),
            ..Default::default()
        };
        old.normalize_unattended();
        assert!(old.bypass_nro, "未开无人值守的旧任务行为不变");
        assert_eq!(old.username, "Alice");
    }

    #[test]
    fn unattended_cleanup_and_password_consistency() {
        let base = InstallOptions {
            unattended: true,
            computer_name: "PC-01".into(),
            username: "Admin".into(),
            password: "Sec<&ret".into(),
            ..Default::default()
        };
        let xml = build_unattend("amd64", &base).unwrap();
        assert!(xml.contains("Sec&lt;&amp;ret"));
        assert!(xml.contains("<AutoLogon>"));
        assert!(xml.contains("DefaultPassword"));
        assert!(xml.contains("reg delete"), "自动登录密码必须调度清理");
        assert!(xml.contains("unattend.xml"));
        assert!(xml.contains("unattend.xml.palingenesis-bak"));
        assert!(xml.contains("FirstLogonCommands"));
        assert_eq!(
            xml.matches("Sec&lt;&amp;ret").count(),
            2,
            "非 Administrator 的普通账户：LocalAccount + AutoLogon 两处副本"
        );

        let empty = InstallOptions {
            password: String::new(),
            ..base.clone()
        };
        let xml = build_unattend("amd64", &empty).unwrap();
        assert!(
            xml.contains("<PlainText>true</PlainText>"),
            "模板空密码也写 PlainText=true"
        );
        assert!(!xml.contains("<PlainText>false</PlainText>"));
    }

    #[test]
    fn unattend_failure_guard_deletes_written_file_on_early_exit() {
        let dir = std::env::temp_dir().join(format!("pal-options-unattend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("unattend.xml");
        std::fs::write(&p, b"secret").unwrap();
        {
            let _g = UnattendWriteGuard {
                path: Some(p.to_string_lossy().to_string()),
                backup: None,
                armed: true,
            };
            // 模拟后续 hive/步骤提前失败：drop 必须删除。
        }
        assert!(!p.exists(), "失败路径必须清理已写的 unattend");
        std::fs::write(&p, b"secret").unwrap();
        {
            let _g = UnattendWriteGuard {
                path: Some(p.to_string_lossy().to_string()),
                backup: None,
                armed: false,
            };
        }
        assert!(p.exists(), "成功路径交给 OOBE 消费，不应提前删");
        // 原有 unattend：失败时恢复备份并清掉刚写的含密码文件/备份副本。
        let bak = dir.join("unattend.xml.palingenesis-bak");
        std::fs::write(&p, b"with-password").unwrap();
        std::fs::write(&bak, b"original").unwrap();
        {
            let _g = UnattendWriteGuard {
                path: Some(p.to_string_lossy().to_string()),
                backup: Some(bak.to_string_lossy().to_string()),
                armed: true,
            };
        }
        assert_eq!(
            std::fs::read(&p).unwrap(),
            b"original",
            "失败时应恢复原 unattend"
        );
        assert!(!bak.exists(), "恢复后不应再留一份备份");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_open_plan_resolves_conflicts_without_failures() {
        let mut opts = InstallOptions {
            unattended: true,
            desktop_this_pc: true,
            disable_uac: true,
            block_bitlocker_auto: true,
            bypass_nro: true,
            bypass_win11_hw: true,
            pe_rescue: true,
            clear_other_disks: true,
            single_c_plan2: true,
            full_disk_wipe: true,
            reg_files: vec!["a.reg".into(), "b.reg".into()],
            ..Default::default()
        };
        opts.hook_after_apply = Some(HookCmd {
            cmd: "f1.cmd".into(),
            ..Default::default()
        });
        opts.hook_setup = Some(HookCmd {
            cmd: "f2.cmd".into(),
            ..Default::default()
        });
        opts.hook_first_logon = Some(HookCmd {
            cmd: "f3.cmd".into(),
            ..Default::default()
        });
        let task = crate::deploy::Task {
            install: opts,
            target_os_major: 10,
            target_os_build: 22631,
            ..Default::default()
        };
        let items = build_advanced_plan(&task);
        let nro = items.iter().find(|i| i.id == "bypass_nro").unwrap();
        assert_eq!(nro.status, AdvStatus::Skipped);
        assert!(nro.detail.contains("与无人值守二选一"));
        assert!(items.iter().all(|i| i.status != AdvStatus::Failed));
        let pos = |id: &str| items.iter().position(|i| i.id == id).unwrap();
        assert!(pos("hook_f2") < pos("hook_f3"));
        assert!(pos("hook_f3") < pos("auto_logon_clean"));
        for id in ["merge_d", "escort"] {
            let it = items.iter().find(|i| i.id == id).unwrap();
            assert_eq!(it.phase, AdvPhase::Postboot);
            assert_eq!(it.status, AdvStatus::Waiting);
        }
        let clear_disks = items.iter().find(|i| i.id == "clear_disks").unwrap();
        assert_eq!(clear_disks.phase, AdvPhase::Postboot);
        assert_eq!(clear_disks.status, AdvStatus::Skipped);
        assert!(clear_disks.detail.contains("全盘清理软件护航"));
        for id in [
            "unattended",
            "desktop_icon",
            "uac_off",
            "bitlocker_off",
            "win11_bypass",
            "reg_import",
            "hook_f1",
            "pe_rescue",
        ] {
            let it = items.iter().find(|i| i.id == id).unwrap();
            assert!(it.is_pe_item(), "{id} 应属于 PE 内执行");
        }
        assert!(build_advanced_plan(&crate::deploy::Task::default()).is_empty());
    }

    #[test]
    fn f1_failure_is_independent_and_does_not_abort_other_items() {
        #[cfg(windows)]
        {
            let opts = InstallOptions {
                hook_after_apply: Some(HookCmd {
                    cmd: "Z:\\no-such-f1-script-12345.cmd".into(),
                    args: String::new(),
                    hidden: true,
                    wait: true,
                    fail_abort: true,
                }),
                reg_files: vec!["Z:\\no-such-12345.reg".into()],
                ..Default::default()
            };
            let task = crate::deploy::Task {
                install: opts,
                ..Default::default()
            };
            let mut noop = || {};
            let items = apply_advanced_options('Z', 'Z', &task, &mut |_| {}, &mut noop, |_| {});
            let f1 = items.iter().find(|i| i.id == "hook_f1").unwrap();
            let reg = items.iter().find(|i| i.id == "reg_import").unwrap();
            assert_eq!(f1.status, AdvStatus::Failed);
            assert_eq!(reg.status, AdvStatus::Failed);
            assert!(f1.error.is_some() && reg.error.is_some());
        }
    }

    #[test]
    fn unattended_first_logon_commands_run_f3_before_autologon_cleanup() {
        let mut opt = InstallOptions {
            unattended: true,
            ..Default::default()
        };
        opt.hook_first_logon = Some(HookCmd {
            cmd: r"\Palingenesis\payload\hooks\f3_my.cmd".into(),
            args: String::new(),
            ..Default::default()
        });
        let xml = build_unattend("amd64", &opt).unwrap();
        let f3_pos = xml
            .find("f3_f3_my.cmd.run.cmd")
            .expect("FirstLogonCommands 应包含 F3 包装脚本");
        let clean_pos = xml.find("清除自动登录密码").expect("应包含自动登录清理");
        assert!(f3_pos < clean_pos, "F3 必须先于自动登录清理执行");
        let wrapper = f3_wrapper_name(opt.hook_first_logon.as_ref().unwrap());
        assert_eq!(wrapper, "f3_f3_my.cmd.run.cmd");
        let body = f3_wrapper_body("call \"%~dp0f3_my.cmd\"");
        assert!(body.contains("Palingenesis-first-logon.log"));
        assert!(
            body.contains("echo [PalingenesisExitCode=%errorlevel%] >> \"%LOCALAPPDATA%\\Palingenesis-first-logon.log\""),
            "F3 包装脚本必须写入真实退出码标记：{body}"
        );
    }

    #[test]
    fn ensure_postboot_unattend_creates_minimal_without_changing_oobe() {
        let root = std::env::temp_dir().join(format!(
            "pal-options-postboot-unattend-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut logs = Vec::new();
        let changed = ensure_postboot_unattend(&root, "amd64", &mut |s| logs.push(s.to_string()))
            .unwrap();
        assert!(changed);
        let path = root.join("Windows/Panther/unattend.xml");
        let xml = std::fs::read_to_string(&path).unwrap();
        assert!(xml.contains(POSTBOOT_UNATTEND_MARKER));
        assert!(xml.contains("Microsoft-Windows-Deployment"));
        assert!(xml.contains("RunSynchronousCommand"));
        assert!(xml.contains("bootstrap.cmd"));
        assert!(!xml.contains("<OOBE>"), "不能替用户开启/改动 OOBE 设置");
        assert!(!xml.contains("<UserAccounts>"));
        let again = ensure_postboot_unattend(&root, "amd64", &mut |_| {}).unwrap();
        assert!(!again);
        assert_eq!(logs.len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ensure_postboot_unattend_merges_into_existing_without_losing_settings() {
        let root = std::env::temp_dir().join(format!(
            "pal-options-postboot-merge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("Windows/Panther");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unattend.xml");
        let existing = r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <ComputerName>KEEP-ME</ComputerName>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <OOBE><HideEULAPage>true</HideEULAPage></OOBE>
    </component>
  </settings>
</unattend>
"#;
        std::fs::write(&path, existing).unwrap();
        let changed = ensure_postboot_unattend(&root, "amd64", &mut |_| {}).unwrap();
        assert!(changed);
        let merged = std::fs::read_to_string(&path).unwrap();
        assert!(merged.contains("<ComputerName>KEEP-ME</ComputerName>"));
        assert!(merged.contains("<HideEULAPage>true</HideEULAPage>"));
        assert!(merged.contains(POSTBOOT_UNATTEND_MARKER));
        assert!(merged.contains("bootstrap.cmd"));
        assert!(dir.join("unattend.xml.palingenesis-bak").is_file());
        let again = ensure_postboot_unattend(&root, "amd64", &mut |_| {}).unwrap();
        assert!(!again);
        assert_eq!(merged.matches(POSTBOOT_UNATTEND_MARKER).count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ensure_postboot_unattend_appends_order_into_existing_deployment_component() {
        let root = std::env::temp_dir().join(format!(
            "pal-options-postboot-deploy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("Windows/Panther");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unattend.xml");
        let existing = r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="specialize">
    <component name="Microsoft-Windows-Deployment" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
      <RunSynchronous>
        <RunSynchronousCommand wcm:action="add"><Order>1</Order><Path>cmd.exe /c echo keep</Path></RunSynchronousCommand>
      </RunSynchronous>
    </component>
  </settings>
</unattend>
"#;
        std::fs::write(&path, existing).unwrap();
        assert!(ensure_postboot_unattend(&root, "amd64", &mut |_| {}).unwrap());
        let merged = std::fs::read_to_string(&path).unwrap();
        assert!(merged.contains("echo keep"));
        assert!(merged.contains("<Order>2</Order>"));
        assert_eq!(merged.matches("name=\"Microsoft-Windows-Deployment\"").count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }
}
