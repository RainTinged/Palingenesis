//! 真实装机执行器（桌面准备 + PE 内执行）。
//!
//! 桌面侧：`peboot` 把 PE 准备好后，本模块负责写 `task.json`（目标磁盘签名/分区序号、
//! 镜像相对路径+索引、引导模式），PE 侧：读任务 → 校验磁盘 → 磁盘分区/格式化 →
//! 应用映像 → 重建引导 → 高级安装选项 → 清理并重启。
//!
//! 约定：PE 里盘符不可信，一律用 `磁盘号 + 分区序号` 通过 diskpart 定位。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::run_tool as run;

use std::sync::atomic::{AtomicBool, Ordering};

/// PE 部署协作式取消：阶段边界检查；只影响本次进程。
/// （新规则：部署一旦开始窗口锁定，不提供取消部署；保留接口仅用于兼容/中止保护。）
static PE_CANCEL: AtomicBool = AtomicBool::new(false);
/// 第 2 步后 60 秒「高级选项最后确认」的两个选择：立即执行 / 取消高级选项。
static PE_ADV_CONFIRM: AtomicBool = AtomicBool::new(false);
static PE_ADV_CANCEL: AtomicBool = AtomicBool::new(false);

pub fn reset_pe_cancel() {
    PE_CANCEL.store(false, Ordering::SeqCst);
    PE_ADV_CONFIRM.store(false, Ordering::SeqCst);
    PE_ADV_CANCEL.store(false, Ordering::SeqCst);
}

pub fn request_pe_cancel() {
    PE_CANCEL.store(true, Ordering::SeqCst);
}

pub fn pe_cancel_requested() -> bool {
    PE_CANCEL.load(Ordering::SeqCst)
}

/// 立即执行高级选项（跳过剩余确认倒计时）。
pub fn request_pe_adv_confirm() {
    PE_ADV_CONFIRM.store(true, Ordering::SeqCst);
}

/// 取消高级选项：只跳过第 3 张卡与系统端登记任务，第 4 张重建引导仍继续。
pub fn request_pe_adv_cancel() {
    PE_ADV_CANCEL.store(true, Ordering::SeqCst);
}

pub fn pe_adv_confirm_requested() -> bool {
    PE_ADV_CONFIRM.load(Ordering::SeqCst)
}

pub fn pe_adv_cancel_requested() -> bool {
    PE_ADV_CANCEL.load(Ordering::SeqCst)
}

fn check_pe_cancel() -> Result<(), String> {
    if pe_cancel_requested() {
        Err("已取消部署：已停止后续步骤，目标盘可能停在未完成状态，请重启后重试。".to_string())
    } else {
        Ok(())
    }
}

use serde::{Deserialize, Serialize};

/// 部署任务（落在 `<存储分区>\Palingenesis\task.json`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    /// `deploy` / `diagnostic`
    pub mode: String,
    pub created: String,
    /// 目标磁盘号（PhysicalDriveN）
    pub target_disk: u32,
    /// 目标分区在磁盘内的 1-based 序号（按偏移排序）
    pub target_part: u32,
    pub target_offset: u64,
    pub target_size: u64,
    pub target_vol: String,
    pub target_label: String,
    /// 磁盘签名（MBR 4 字节 / GPT DiskId.data1），PE 里先核对再动手
    pub disk_sig: u32,
    pub disk_model: String,
    pub uefi: bool,
    /// 同盘 ESP 的分区序号（UEFI 用；MBR 为 None）
    pub esp_part: Option<u32>,
    /// 镜像相对存储分区根的路径，如 `\ISO\Win11.iso`
    pub image_rel: String,
    /// 分卷 WIM 的全部卷（相对存储分区根路径，首卷在前）；空 = 单文件镜像
    pub image_parts: Vec<String>,
    /// `iso` / `wim` / `esd`
    pub image_kind: String,
    /// WIM/ESD 镜像索引（1 起）
    pub image_index: u32,
    pub image_sha256: String,
    pub edition: String,
    /// 存储分区盘符（桌面侧的，仅用于日志）
    pub storage_vol: String,
    /// PE 引导负载（pe.wim / boot.sdi）所在卷（桌面侧的，仅用于记录与撤销清理）
    pub boot_vol: String,
    /// 自建 BCD 条目（PE 里清理用）
    pub bcd_guid: String,
    /// ramdisk 选项对象标识（自建 GUID 时 PE 里一并清理；{ramdiskoptions} 留着不动）
    pub ramdisk_guid: String,
    /// 是否格式化目标分区（第 1 步「选项」）
    pub format_partition: bool,
    /// 是否重建引导（第 1 步「选项」）
    pub add_boot: bool,
    /// 诊断模式跑完是否自动重启
    pub reboot_after: bool,
    /// 日志详细程度（0 标准 / 1 详细 / 2 仅错误），桌面侧设置随任务带到 PE
    pub log_level: u8,
    /// 目标镜像 Windows 主版本（6 = Win7，10 = Win10/11；0 = 未知）
    pub target_os_major: u32,
    /// 目标镜像 build 号；Win10/11 主版本同为 10，用 build 22000 区分
    pub target_os_build: u32,
    /// 目标镜像架构：`amd64` / `x86` / `arm64` / `arm` / 空 = 未知
    pub target_arch: String,
    /// F5 用户驱动根目录；空 = 使用软件目录下的 `Drivers\User`（其下按 Win7/Win10/Win11 分目录）
    pub custom_driver_dir: String,
    /// 用户驱动是否已在桌面阶段复制进 `payload\drivers-custom`。
    /// 旧版本任务没有该字段，按 true 处理（其桌面阶段已做过暂存），避免 PE 内再次删目录重拷。
    #[serde(default = "legacy_custom_drivers_staged")]
    pub custom_drivers_staged: bool,
    /// 高级安装选项（无人值守 / 注册表 / 钩子 / 清盘等）
    pub install: crate::options::InstallOptions,
    /// 第几次部署尝试（报告/日志按 attempt 编号保留，不覆盖历史）
    pub attempt: u32,
    /// 用户在第 2 步后 60 秒最后确认窗口选择了「取消高级选项」
    pub advanced_cancelled: bool,
    /// 本机是否启用 PE 修复箱（第 3 张卡 PE 内附加操作）
    pub pe_rescue_enabled: bool,
    /// F2/F3 是否已在 PE 内成功挂接/登记（失败时进入系统后不再登记/执行该任务）
    pub hook_f2_registered: bool,
    pub hook_f3_registered: bool,
}

impl Default for Task {
    fn default() -> Self {
        Task {
            mode: "deploy".into(),
            created: String::new(),
            target_disk: 0,
            target_part: 0,
            target_offset: 0,
            target_size: 0,
            target_vol: String::new(),
            target_label: String::new(),
            disk_sig: 0,
            disk_model: String::new(),
            uefi: true,
            esp_part: None,
            image_rel: String::new(),
            image_parts: Vec::new(),
            image_kind: String::new(),
            image_index: 1,
            image_sha256: String::new(),
            edition: String::new(),
            storage_vol: String::new(),
            boot_vol: String::new(),
            bcd_guid: String::new(),
            ramdisk_guid: String::new(),
            log_level: 0,
            target_os_major: 0,
            target_os_build: 0,
            target_arch: String::new(),
            custom_driver_dir: String::new(),
            custom_drivers_staged: false,
            install: crate::options::InstallOptions::default(),
            attempt: 1,
            advanced_cancelled: false,
            pe_rescue_enabled: false,
            hook_f2_registered: true,
            hook_f3_registered: true,
            // 破坏性字段默认值必须保守；真正执行由各调用方显式决定。
            format_partition: false,
            add_boot: false,
            reboot_after: false,
        }
    }
}

fn legacy_custom_drivers_staged() -> bool {
    true
}

pub fn write_task(path: &str, t: &Task) -> Result<(), String> {
    let text = serde_json::to_string_pretty(t).map_err(|e| e.to_string())?;
    if let Some(d) = Path::new(path).parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text + "\n").map_err(|e| format!("写 {path} 失败：{e}"))
}

pub fn read_task(path: &str) -> Result<Task, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读 {path} 失败：{e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("task.json 解析失败：{e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "task.json 顶层不是对象".to_string())?;
    // `#[serde(default)]` 只适合给可选字段补默认值，绝不能用来补破坏性字段。
    // 缺少必要的控制字段时直接拒绝，不能让默认 true 的格式化/重启继续执行。
    const REQUIRED: &[&str] = &[
        "mode",
        "created",
        "target_disk",
        "target_part",
        "target_offset",
        "target_size",
        "target_vol",
        "disk_sig",
        "uefi",
        "image_rel",
        "image_kind",
        "image_index",
        "format_partition",
        "add_boot",
        "reboot_after",
        "storage_vol",
        "install",
    ];
    let missing: Vec<&str> = REQUIRED
        .iter()
        .copied()
        .filter(|k| !obj.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        return Err(format!("task.json 缺少必要字段：{}", missing.join(", ")));
    }
    let task: Task =
        serde_json::from_value(value).map_err(|e| format!("task.json 解析失败：{e}"))?;
    match task.mode.as_str() {
        "diagnostic" => {}
        "deploy" => {
            if task.image_rel.trim().is_empty() {
                return Err("task.json 缺少镜像路径".into());
            }
            if !matches!(task.image_kind.as_str(), "iso" | "wim" | "esd" | "swm") {
                return Err(format!("task.json 的镜像类型无效：{}", task.image_kind));
            }
            if task.target_part == 0 || task.target_size == 0 {
                return Err("task.json 目标分区身份不完整（分区号或大小缺失）".into());
            }
            if task.target_disk > 31 {
                return Err(format!("task.json 目标磁盘号无效：{}", task.target_disk));
            }
            if task.storage_vol.trim().is_empty() {
                return Err("task.json 缺少存储卷标识".into());
            }
        }
        other => return Err(format!("task.json 模式无效：{other}")),
    }
    Ok(task)
}

/// PE 里找任务：扫 C..Z，跳过 PE 自己的系统盘（X:），找 `\Palingenesis\task.json`。
/// 只接受通过安全校验的任务；多个候选按创建时间取最新，存储卷匹配与 mtime 用于平局。
/// PE 盘符可能和桌面不同，所以 storage_vol 只作优先匹配，不能作为硬过滤。
pub fn find_task() -> Option<(char, String, Task)> {
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "X:".to_string());
    let skip = sys.chars().next().unwrap_or('X').to_ascii_uppercase();
    type TaskRank = (String, bool, u128, u32);
    let mut best: Option<(TaskRank, (char, String, Task))> = None;
    for c in 'C'..='Z' {
        if c == skip {
            continue;
        }
        let p = format!("{c}:\\Palingenesis\\task.json");
        if !Path::new(&p).is_file() {
            continue;
        }
        let t = match read_task(&p) {
            Ok(t) => t,
            Err(e) => {
                crate::log::warn("deploy", &format!("跳过无效任务 {p}：{e}"));
                continue;
            }
        };
        let task_vol = t
            .storage_vol
            .trim()
            .trim_end_matches(':')
            .chars()
            .next()
            .map(|x| x.to_ascii_uppercase());
        // PE 里盘符可能与桌面不同，storage_vol 只能作为“优先匹配”而不能作为硬条件。
        let vol_match = task_vol == Some(c);
        if !vol_match {
            crate::log::warn(
                "deploy",
                &format!(
                    "任务 {p} 记录的桌面存储卷是 {}，当前盘为 {c}:（PE 盘符可能已变）",
                    t.storage_vol
                ),
            );
        }
        let mtime = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        // 先按任务创建时间取最新，再以存储卷匹配、文件 mtime 和盘符顺序打破平局。
        let key = (t.created.clone(), vol_match, mtime, c as u32);
        if best.as_ref().is_none_or(|(old, _)| key > *old) {
            best = Some((key, (c, p, t)));
        }
    }
    best.map(|(_, found)| found)
}

/// 当前已占用盘符的位图（bit0=A … bit25=Z）：直接问系统，不看根目录能否访问。
/// 空光驱 / 脱机卷 / 无介质读卡器的根目录 Path::exists 可能是 false，但盘符其实已被占用。
fn logical_drive_mask() -> Option<u32> {
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    // 0 既表示失败也可能（理论上）一个盘符都没有：此时不猜，交回调用方报错。
    (mask != 0).then_some(mask)
}

/// 从位图里按 Z→D 选第一个未占用盘符（纯逻辑，便于单测）。
fn free_letter_from_mask(mask: u32) -> Option<char> {
    ('D'..='Z').rev().find(|c| {
        let bit = 1u32 << (*c as u8 - b'A');
        mask & bit == 0
    })
}

fn letter_in_use(letter: char) -> bool {
    logical_drive_mask().is_some_and(|mask| mask & (1u32 << (letter as u8 - b'A')) != 0)
}

/// 找空闲盘符（默认从 Z 往前）。
///
/// 用 GetLogicalDrives 的真实盘符位图，而不是 Path::exists：否则空光驱 / 脱机卷的
/// 盘符会被误判为空闲，diskpart assign 失败后还会白等 4 秒。
pub fn free_letter() -> Option<char> {
    free_letter_from_mask(logical_drive_mask()?)
}

fn diskpart(script: &str, log: &mut dyn FnMut(&str)) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("pal-diskpart-{}.txt", std::process::id()));
    std::fs::write(&path, script).map_err(|e| e.to_string())?;
    let out = {
        let mut c = Command::new(crate::system32("diskpart.exe"));
        crate::hide_console(&mut c);
        c.arg("/s").arg(&path).output()
    };
    let _ = std::fs::remove_file(&path);
    let out = out.map_err(|e| format!("启动 diskpart 失败：{e}"))?;
    let text = format!(
        "{}{}",
        crate::decode_console(&out.stdout),
        crate::decode_console(&out.stderr)
    );
    log(&text);
    if !out.status.success() {
        return Err("diskpart 返回失败".into());
    }
    Ok(text)
}

/// 格式化后按系统真实卷信息确认：NTFS、卷标一致、容量可读。
/// 不只看 format.com/diskpart 的退出码 —— diskpart 的不少脚本错误仍然返回 0。
fn verify_formatted_volume(letter: char, label: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW};
    let root: Vec<u16> = format!("{letter}:\\")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let text = |buf: &[u16]| -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    };
    let mut last = String::from("卷尚未就绪");
    for _ in 0..15 {
        let mut name = vec![0u16; 128];
        let mut fs = vec![0u16; 32];
        let mut total = 0u64;
        let mut free = 0u64;
        let info_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                Some(&mut name),
                None,
                None,
                None,
                Some(&mut fs),
            )
        };
        let space_ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(root.as_ptr()),
                None,
                Some(&mut total),
                Some(&mut free),
            )
        };
        if info_ok.is_ok() && space_ok.is_ok() && total > 0 {
            let got_fs = text(&fs);
            let got_label = text(&name);
            if got_fs.eq_ignore_ascii_case("NTFS") && got_label.eq_ignore_ascii_case(label) {
                return Ok(());
            }
            last = format!("文件系统={got_fs:?} 卷标={got_label:?}（期望 NTFS/{label:?}）");
        } else {
            last = "读不到格式化后的卷信息".into();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Err(format!("格式化后校验失败：{last}"))
}

/// 把磁盘上的第 `part` 个分区挂到 `letter`。
pub fn assign_partition(
    disk: u32,
    part: u32,
    letter: char,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let script =
        format!("select disk {disk}\r\nselect partition {part}\r\nassign letter={letter}\r\n");
    diskpart(&script, log)?;
    // 分配后验证：盘符必须出现在 GetLogicalDrives 位图里，且其 disk extents 确实指向目标盘。
    // 不只用 Path::exists（空光驱 / 脱机卷会误报）；读不到归属时继续等。
    // 超时仍读不到归属时必须中止，不能用「盘符出现过」代替目标盘身份确认。
    let mut seen = false;
    for _ in 0..20 {
        if letter_in_use(letter) {
            seen = true;
            match crate::usb::volume_disks(letter) {
                Some(disks) if disks.contains(&disk) => return Ok(()),
                Some(disks) => {
                    return Err(format!(
                        "盘符 {letter}: 已出现但属于磁盘 {disks:?}，不是目标磁盘 {disk}，已中止"
                    ));
                }
                None => {}
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if seen {
        return Err(format!(
            "分区已分配 {letter}:，但读不到其物理盘归属，无法确认是否目标磁盘 {disk}；已中止后续操作。"
        ));
    }
    Err(format!("分区已分配 {letter}: 但仍不可访问"))
}

/// 快格 + NTFS + 卷标。
pub fn format_partition(
    letter: char,
    label: &str,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if label.is_empty()
        || label.chars().count() > 32
        || label.chars().any(|c| c.is_control() || c == '"')
    {
        return Err("卷标无效：不能包含控制字符/引号，长度 1..=32".into());
    }
    // 先用 format.com（PE 自带），失败或格式化后验证不通过再用 diskpart 兜底。
    // 注意 `/V:` 必须和卷标连成一个参数（/V:Windows）；拆成 "/V:" + "Windows"
    // 会被 format.com 当成多余的无效参数（退出码 4，日志里会看到「无效参数 - Windows」）。
    let vol = format!("{letter}:");
    let volume_label = format!("/V:{label}");
    let r = run("format.com", &[&vol, "/FS:NTFS", "/Q", "/Y", &volume_label]);
    match r {
        Ok(out) => {
            log(&out);
            match verify_formatted_volume(letter, label) {
                Ok(()) => return Ok(()),
                Err(e) => log(&format!(
                    "format.com 返回成功但校验不通过：{e}；尝试 diskpart 兜底"
                )),
            }
        }
        Err(e) => log(&format!("format.com 失败，改用 diskpart：{e}")),
    }
    // diskpart 对很多脚本错误仍返回 0：去掉 noerr，并在命令返回后重新读取真实卷信息。
    let script = format!("select volume {letter}\r\nformat fs=ntfs quick label={label}\r\n");
    diskpart(&script, log)?;
    verify_formatted_volume(letter, label).map_err(|e| format!("diskpart 格式化后校验失败：{e}"))
}

/// 应用映像（wim/esd；ISO 由调用方先挂载出 wim 路径）。
/// 重建引导：UEFI 写 ESP；Legacy 写 MBR/VBR + 目标分区 + 标活动分区。
pub fn rebuild_boot(
    task: &Task,
    target: char,
    esp: Option<char>,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    // 先把「待引导的系统」本身核一遍：装错索引 / 应用不完整时这里就能拦住，
    // 不至于重启后只看到「自动修复」。
    let winloads = [
        format!("{target}:\\Windows\\System32\\winload.efi"),
        format!("{target}:\\Windows\\System32\\winload.exe"),
    ];
    if !winloads.iter().any(|p| Path::new(p).is_file()) {
        return Err(format!(
            "{target}:\\Windows 下没有 winload.efi/.exe —— 应用的可能不是完整系统映像（选错索引？），已中止重建引导"
        ));
    }
    if !Path::new(&format!("{target}:\\Windows\\System32\\config\\SYSTEM")).is_file() {
        return Err(format!(
            "{target}:\\Windows\\System32\\config\\SYSTEM 不存在 —— 系统注册表没写进去，应用映像可能不完整"
        ));
    }
    log(&format!(
        "{target}:\\Windows 完整性检查通过（winload + SYSTEM）"
    ));

    match esp {
        Some(s) => {
            // 注意：bcdboot 的目标卷必须用 `/s <卷>` 指定，写成第二个位置参数会报
            // 退出码 87（参数无效）——这正是之前「自动修复」的根因。
            run(
                "bcdboot.exe",
                &[
                    &format!("{target}:\\Windows"),
                    "/s",
                    &format!("{s}:"),
                    "/f",
                    "UEFI",
                ],
            )
            .map(|out| {
                log(&out);
            })?;
            if !Path::new(&format!("{s}:\\EFI\\Microsoft\\Boot\\bootmgfw.efi")).is_file() {
                return Err("bcdboot 完成但 ESP 上没有 bootmgfw.efi".into());
            }
            log(&format!("ESP {s}: 上已有 bootmgfw.efi"));
        }
        None => {
            // MBR/Legacy（本软件只让 Win7 走这条）：
            // 引导链 = MBR 引导代码 → 活动分区 VBR → bootmgr → BCD。
            // bcdboot 只写 bootmgr/BCD，不碰 MBR、也不设活动分区，所以这里必须补全。
            let vol = format!("{target}:");
            let bootsect = crate::resolve_tool("bootsect.exe");
            if Path::new(&bootsect).is_file() {
                run("bootsect.exe", &["/nt60", &vol, "/mbr", "/force"]).map(|out| {
                    log(&out);
                })?;
                log("bootsect：MBR 与目标分区引导扇区已写入");
            } else {
                // 兜底：极简 PE 可能没带 bootsect.exe。若磁盘已有 MBR 引导代码，
                // format 已写好 VBR，bcdboot + active 仍可启动；否则必须中止。
                match crate::hw::mbr_boot_code_ok(task.target_disk) {
                    Some(true) => log(&format!(
                        "未找到 bootsect.exe（{bootsect}），沿用磁盘现有 MBR 引导代码（仅重写 VBR/BCD/active）"
                    )),
                    _ => {
                        return Err(format!(
                            "缺少 bootsect.exe（{bootsect}），且磁盘 MBR 引导代码不可用，无法建立 Legacy 引导"
                        ))
                    }
                }
            }

            let src = format!("{target}:\\Windows");
            let bios_args = [src.as_str(), "/s", &vol, "/f", "BIOS"];
            match run("bcdboot.exe", &bios_args) {
                Ok(out) => log(&out),
                Err(e) => {
                    // Win7 自带的 bcdboot 没有 /f（Win8+ 才有）：去掉 /f 再试一次，
                    // 没有 /f 时默认就是写 BIOS 引导文件。
                    log(&format!("bcdboot /f BIOS 失败，去掉 /f 重试：{e}"));
                    let compat_args = [src.as_str(), "/s", &vol];
                    run("bcdboot.exe", &compat_args).map(|out| log(&out))?;
                }
            }
            if !Path::new(&format!("{target}:\\bootmgr")).is_file() {
                return Err("bcdboot 完成但目标分区没有 bootmgr".into());
            }
            if !Path::new(&format!("{target}:\\Boot\\BCD")).is_file() {
                return Err("bcdboot 完成但目标分区没有 Boot\\BCD".into());
            }
            log("目标分区已有 bootmgr + Boot\\BCD");

            // 最后才接管活动分区：bcdboot 失败时旧的 active 仍在，至少还能回旧系统。
            set_mbr_active(task.target_disk, task.target_part, log)?;
        }
    }

    // 把重建后的引导项记进日志：出问题时能直接看出 device/path 指向哪里
    if let Ok(out) = run("bcdedit.exe", &["/enum", "{default}"]) {
        for ln in out.lines().take(14) {
            log(&format!("default| {ln}"));
        }
    }
    Ok(())
}

/// 生成 MBR 活动分区接管脚本：先清掉同盘其他 active，再把目标设为 active。
/// 单独抽出来便于单测（真正执行时还会回读 MBR 校验）。
fn mbr_active_script(disk: u32, target: u32, actives: &[u32]) -> String {
    let mut s = format!("select disk {disk}\r\n");
    for a in actives {
        if *a != target {
            s.push_str(&format!("select partition {a}\r\ninactive\r\n"));
        }
    }
    s.push_str(&format!("select partition {target}\r\nactive\r\n"));
    s
}

/// 把目标分区设为同盘唯一活动分区并回读校验（MBR 接管策略）。
fn set_mbr_active(disk: u32, target: u32, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let actives =
        crate::hw::mbr_active_parts(disk).ok_or("读不到 MBR 分区表，无法安全设置活动分区")?;
    let script = mbr_active_script(disk, target, &actives);
    log(&format!(
        "接管 MBR 活动分区：目标 = 分区 {target}，原 active = {actives:?}"
    ));
    diskpart(&script, log)?;
    let after = crate::hw::mbr_active_parts(disk).ok_or("设置活动分区后读不回 MBR 分区表")?;
    if !after.contains(&target) {
        return Err("diskpart 已执行，但目标分区仍不是活动分区".into());
    }
    if after.iter().any(|a| *a != target) {
        return Err(format!(
            "同盘仍存在其他活动分区 {after:?}，重启可能进错系统，已中止"
        ));
    }
    log(&format!(
        "MBR 活动分区已接管到分区 {target}（旧系统引导将不再使用）"
    ));
    Ok(())
}

/// 清理自建引导项（PE 里部署成功后调用）。
pub fn cleanup_boot(guid: &str, rd: &str, uefi: bool, log: &mut dyn FnMut(&str)) {
    if guid.is_empty() {
        return;
    }
    let _ = run("bcdedit.exe", &["/delete", guid, "/f"]).map(|o| log(&o));
    if !rd.is_empty() && rd != "{ramdiskoptions}" {
        let _ = run("bcdedit.exe", &["/delete", rd, "/f"]).map(|o| log(&o));
    }
    let _ = uefi;
    for fw in ["{fwbootmgr}", "{bootmgr}"] {
        let _ = run("bcdedit.exe", &["/deletevalue", fw, "bootsequence"]).map(|o| log(&o));
    }
}

pub fn reboot() {
    crate::log::warn("deploy", "触发重启（5 秒）");
    let mut c = Command::new(crate::system32("shutdown.exe"));
    crate::hide_console(&mut c);
    let _ = c.args(["/r", "/t", "5", "/f"]).spawn();
}

/// 延迟重启（秒）：给无界面 PE 流程留时间（GUI 完成页改用 UI 倒计时和 [`force_reboot_now`]）。
pub fn reboot_delayed(secs: u32) {
    crate::log::warn("deploy", &format!("触发重启（{secs} 秒后）"));
    let mut c = Command::new(crate::system32("shutdown.exe"));
    crate::hide_console(&mut c);
    let _ = c.args(["/r", "/t", &secs.to_string(), "/f"]).spawn();
}

/// 立即强制重启的尝试步骤（按平台取不同顺序，便于单测核对策略）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RebootStep {
    /// WinPE 下优先异步启动 wpeutil reboot：spawn 成功即视为已发起。
    WpeutilSpawn,
    /// 异步启动 shutdown.exe /r /t 0 /f。
    ShutdownSpawn,
    /// 原生 ExitWindowsEx。
    Native,
    /// 阻塞式等待 wpeutil reboot 返回。
    WpeutilWait,
    /// 阻塞式等待 shutdown.exe 返回。
    ShutdownWait,
}

fn reboot_steps(is_winpe: bool) -> &'static [RebootStep] {
    // WinPE 里 ExitWindowsEx 可能返回成功但实际不重启，必须优先 wpeutil reboot（异步）。
    const WINPE: &[RebootStep] = &[
        RebootStep::WpeutilSpawn,
        RebootStep::ShutdownSpawn,
        RebootStep::Native,
        RebootStep::WpeutilWait,
        RebootStep::ShutdownWait,
    ];
    // 普通 Windows 保持原生 ExitWindowsEx → shutdown.exe 顺序。
    const DESKTOP: &[RebootStep] = &[RebootStep::Native, RebootStep::ShutdownWait];
    if is_winpe {
        WINPE
    } else {
        DESKTOP
    }
}

/// 异步启动一个外部工具：spawn 成功即返回 Ok（不等待子进程结束）。
fn spawn_tool(program: &str, args: &[&str]) -> Result<(), String> {
    use std::process::Command;
    let exe = crate::resolve_tool(program);
    let mut c = Command::new(&exe);
    crate::hide_console(&mut c);
    match c.args(args).spawn() {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("启动 {program} 失败：{e}")),
    }
}

/// 立即强制重启。WinPE 下优先异步 `wpeutil reboot`（spawn 成功即返回），失败再依次回退
/// shutdown.exe spawn、ExitWindowsEx、阻塞式 wpeutil/shutdown；普通 Windows 保持
/// ExitWindowsEx → shutdown.exe。只有发起成功才返回 Ok；错误包含每一步的原因，供界面提示与日志排查。
pub fn force_reboot_now() -> Result<&'static str, String> {
    let mut errors: Vec<String> = Vec::new();
    let steps = reboot_steps(crate::env::is_winpe());

    for step in steps {
        match step {
            RebootStep::WpeutilSpawn => match spawn_tool("wpeutil.exe", &["reboot"]) {
                Ok(()) => {
                    crate::log::info("reboot", "立即重启：已启动 wpeutil reboot");
                    return Ok("wpeutil reboot");
                }
                Err(e) => {
                    let msg = format!("wpeutil（spawn）：{e}");
                    crate::log::warn("reboot", &format!("立即重启：{msg}"));
                    errors.push(msg);
                }
            },
            RebootStep::ShutdownSpawn => match spawn_tool("shutdown.exe", &["/r", "/t", "0", "/f"]) {
                Ok(()) => {
                    crate::log::info("reboot", "立即重启：已启动 shutdown.exe");
                    return Ok("shutdown.exe");
                }
                Err(e) => {
                    let msg = format!("shutdown.exe（spawn）：{e}");
                    crate::log::warn("reboot", &format!("立即重启：{msg}"));
                    errors.push(msg);
                }
            },
            RebootStep::Native => {
                #[cfg(windows)]
                match force_reboot_native() {
                    Ok(()) => {
                        crate::log::info("reboot", "立即重启：ExitWindowsEx 成功");
                        return Ok("ExitWindowsEx");
                    }
                    Err(e) => {
                        crate::log::warn("reboot", &format!("立即重启：ExitWindowsEx 失败：{e}"));
                        errors.push(e);
                    }
                }
            }
            RebootStep::WpeutilWait => match crate::run_tool("wpeutil.exe", &["reboot"]) {
                Ok(_) => {
                    crate::log::info("reboot", "立即重启：wpeutil reboot 成功");
                    return Ok("wpeutil reboot");
                }
                Err(e) => {
                    let msg = format!("wpeutil：{e}");
                    crate::log::warn("reboot", &format!("立即重启：{msg}"));
                    errors.push(msg);
                }
            },
            RebootStep::ShutdownWait => match crate::run_tool("shutdown.exe", &["/r", "/t", "0", "/f"]) {
                Ok(_) => {
                    crate::log::info("reboot", "立即重启：shutdown.exe 成功");
                    return Ok("shutdown.exe");
                }
                Err(e) => {
                    let msg = format!("shutdown.exe：{e}");
                    crate::log::warn("reboot", &format!("立即重启：{msg}"));
                    errors.push(msg);
                }
            },
        }
    }

    let e = if errors.is_empty() {
        "没有可用的重启方式".to_string()
    } else {
        errors.join("；")
    };
    crate::log::error("reboot", &format!("立即重启全部失败：{e}"));
    Err(e)
}

#[cfg(windows)]
fn force_reboot_native() -> Result<(), String> {
    use windows::Win32::System::Shutdown::{
        ExitWindowsEx, EWX_FORCE, EWX_REBOOT, EXIT_WINDOWS_FLAGS, SHTDN_REASON_FLAG_PLANNED,
        SHTDN_REASON_MAJOR_APPLICATION, SHTDN_REASON_MINOR_INSTALLATION, SHUTDOWN_REASON,
    };
    crate::enable_privilege("SeShutdownPrivilege")?;
    let flags = EXIT_WINDOWS_FLAGS(EWX_REBOOT.0 | EWX_FORCE.0);
    let reason = SHUTDOWN_REASON(
        SHTDN_REASON_MAJOR_APPLICATION.0
            | SHTDN_REASON_MINOR_INSTALLATION.0
            | SHTDN_REASON_FLAG_PLANNED.0,
    );
    unsafe { ExitWindowsEx(flags, reason).map_err(|e| format!("ExitWindowsEx 失败：{e}")) }
}

/// PE 侧入口（无界面）：返回退出码。与界面版共用 `pe_run`。
pub fn pe_main() -> i32 {
    pe_run(None)
}

/// 第 3 张卡「高级选项进度」的流程状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AdvFlowState {
    /// 尚未到达第 3 张卡
    #[default]
    None,
    /// 第 2 步后等待 60 秒最后确认
    Confirm,
    /// 零高级选项：第 3 张卡「无需执行」，隐藏空进度面板
    NoOptions,
    /// 正在执行 PE 内高级选项
    Running,
    /// 已执行完毕（含失败项，不影响重装结果）
    Done,
    /// 用户取消高级选项：整卡标「已取消」
    Cancelled,
}

/// PE 侧部署进度（GUI 版：后台线程写，界面读）。
#[derive(Clone, Default)]
pub struct PeProgress {
    /// 0 检查/格式化 · 1 应用映像 · 2 高级选项进度 · 3 重建引导 · 4 重启/完成
    /// （done=true 时兼容旧值 phase=3，界面按 done 判定全部完成）
    pub phase: u8,
    /// 当前阶段百分比（应用映像时是 wimlib 的真实进度）
    pub pct: f32,
    pub msg: String,
    pub log: Vec<String>,
    /// 失败原因；有值即视为失败（phase 保留失败时所处的阶段）
    pub err: Option<String>,
    pub done: bool,
    /// 部署完成后自动重启的时刻（界面倒计时用；None = 不自动重启）
    pub reboot_at: Option<std::time::Instant>,
    /// 任务信息（界面摘要卡）
    pub image_name: String,
    pub target: String,
    pub store: String,
    /// 版本显示名（如「Windows 11 专业版」），来自 task.edition；空值回退「Windows」
    pub edition_name: String,
    /// 版本号标签（如「23H2」），按 task.target_os_build 映射
    pub release_label: String,
    /// 目标磁盘号（PhysicalDriveN）
    pub target_disk: u32,
    /// 目标卷（如「C:」），空值回退「C:」
    pub target_vol: String,
    /// 本次部署日志的完整路径（界面「查看完整日志」用）
    pub log_path: String,
    /// 第 3 张卡动态高级选项计划与逐项结果（PE 内 + 进入系统后等待项）
    pub adv_items: Vec<crate::options::AdvItem>,
    pub adv_state: AdvFlowState,
    /// 60 秒最后确认截止时刻（adv_state == Confirm 时有效）
    pub adv_confirm_at: Option<std::time::Instant>,
    /// 第 4 步重建引导后 PE 修复箱是否仍然生效
    pub rescue_effective: bool,
    /// 进入系统后等待任务摘要（不占 PE 进度、不阻塞重启）
    pub postboot_wait: Vec<String>,
}

/// 把任务里的版本/目标盘信息写入 PE 进度（界面 meta 行使用）。
fn apply_task_identity(g: &mut PeProgress, task: &Task) {
    let edition = task.edition.trim();
    g.edition_name = if edition.is_empty() {
        "Windows".to_string()
    } else {
        edition.to_string()
    };
    g.release_label = release_label_for_build(task.target_os_build);
    g.target_disk = task.target_disk;
    let vol = task.target_vol.trim();
    g.target_vol = if vol.is_empty() {
        "C:".to_string()
    } else {
        vol.to_string()
    };
}

/// 按目标镜像 build 号映射 Windows 版本标签（未知返回 `build N`，0 返回空串）。
pub fn release_label_for_build(build: u32) -> String {
    match build {
        10240 => "1507".into(),
        10586 => "1511".into(),
        14393 => "1607".into(),
        15063 => "1703".into(),
        16299 => "1709".into(),
        17134 => "1803".into(),
        17763 => "1809".into(),
        18362 => "1903".into(),
        18363 => "1909".into(),
        19041 => "2004".into(),
        19042 => "20H2".into(),
        19043 => "21H1".into(),
        19044 | 19045 => "22H2".into(),
        22000 => "21H2".into(),
        22621 => "22H2".into(),
        22631 => "23H2".into(),
        26100 => "24H2".into(),
        26200 => "25H2".into(),
        0 => String::new(),
        n => format!("build {n}"),
    }
}

/// 给部署失败原因补上真实日志路径；已含「详细日志见」时不重复拼接。
pub(crate) fn failure_with_log_path(reason: &str, log_path: &str) -> String {
    let reason = reason.trim();
    let log_path = log_path.trim();
    if log_path.is_empty() || reason.contains("详细日志见") {
        reason.to_string()
    } else if reason.is_empty() {
        format!("部署失败；详细日志见 {log_path}")
    } else {
        format!("{reason}；详细日志见 {log_path}")
    }
}

impl PeProgress {
    pub fn failed(&self) -> bool {
        self.err.is_some()
    }

    /// 距离自动重启还有几秒（60 → 1；0 表示已到点/不重启）。
    pub fn reboot_secs_left(&self) -> Option<u32> {
        self.reboot_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            d.as_secs() as u32 + u32::from(d.subsec_millis() > 0)
        })
    }

    /// 高级选项最后确认剩余秒数（Confirm 状态）。
    pub fn adv_confirm_secs_left(&self) -> Option<u32> {
        if self.adv_state != AdvFlowState::Confirm {
            return None;
        }
        self.adv_confirm_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            d.as_secs() as u32 + u32::from(d.subsec_millis() > 0)
        })
    }

    /// PE 内高级选项是否已全部进入终态（含零勾选无需执行/已取消）。
    pub fn adv_pe_terminal(&self) -> bool {
        matches!(
            self.adv_state,
            AdvFlowState::NoOptions | AdvFlowState::Done | AdvFlowState::Cancelled
        )
    }
}

/// 带界面的 PE 部署：进度写进 `prog` 供界面读。与无界面版共用 `pe_run`；
/// 成功后留 GUI 60 秒倒计时，并由任务设置决定是否自动重启。
pub fn pe_main_ui(prog: std::sync::Arc<std::sync::Mutex<PeProgress>>) -> i32 {
    pe_run(Some(prog))
}

/// GUI 完成屏统一留 60 秒给用户看「部署完成」，再自动重启。
const GUI_REBOOT_DELAY_SECS: u32 = 60;

/// 标记 WinPE 直接部署成功，并按 task.reboot_after 写入 GUI 的 60 秒自动重启截止时刻。
/// 返回 true 表示已开启 UI 倒计时；GUI 的 WM_TIMER 到期后会调用 [`force_reboot_now`]（本函数不直接关机）。
fn finish_direct_success(
    prog: &std::sync::Arc<std::sync::Mutex<PeProgress>>,
    reboot_after: bool,
) -> bool {
    let Ok(mut g) = prog.lock() else { return false };
    g.done = true;
    g.phase = 3;
    g.pct = 100.0;
    g.err = None;
    if reboot_after {
        g.msg = format!("部署完成，{GUI_REBOOT_DELAY_SECS} 秒后自动重启");
        g.reboot_at = Some(
            std::time::Instant::now()
                + std::time::Duration::from_secs(GUI_REBOOT_DELAY_SECS as u64),
        );
        true
    } else {
        g.msg = "部署完成，可手动重启".into();
        g.reboot_at = None;
        false
    }
}

/// PE 桌面态（不读 task.json）：直接按内存里的 Task 执行「格式化 → 应用 → 重建引导」。
/// `store` 是镜像所在盘符（`image_rel` 相对它）；成功后遵循 task.reboot_after，
/// 与 PeTask 的 GUI 完成屏一样留 60 秒倒计时并自动重启（弹窗的「取消自动重启」可撤回）。
pub fn run_direct(
    task: &Task,
    store: char,
    prog: &std::sync::Arc<std::sync::Mutex<PeProgress>>,
) -> Result<(), String> {
    crate::log::init();
    let sink = prog.clone();
    let mut log = move |s: &str| {
        for line in s.lines() {
            if line.trim().is_empty() {
                continue;
            }
            crate::log::info("pe", line);
            if let Ok(mut g) = sink.lock() {
                g.log.push(line.to_string());
                if g.log.len() > 500 {
                    let cut = g.log.len() - 500;
                    g.log.drain(0..cut);
                }
            }
        }
    };
    if let Ok(mut g) = prog.lock() {
        g.phase = 0;
        g.pct = 0.0;
        g.msg = "准备部署…".into();
        let (y, m, d, _, _) = crate::now_local();
        g.log_path = format!(
            "{}\\app-{:04}{:02}{:02}.log",
            crate::log::local_dir(),
            y,
            m,
            d
        );
        g.image_name = task
            .image_rel
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&task.image_rel)
            .to_string();
        g.target = format!(
            "磁盘 {} · 分区 {}{}",
            task.target_disk,
            task.target_part,
            if task.target_vol.is_empty() {
                String::new()
            } else {
                format!(" · {}", task.target_vol)
            }
        );
        g.store = format!("{store}:");
        apply_task_identity(&mut g, task);
        g.done = false;
        g.err = None;
        g.reboot_at = None;
    }
    match deploy_inner(store, task, &mut log, Some(prog)) {
        Ok(()) => {
            // GUI 完成页不预排 shutdown：倒计时以 pe_prog.reboot_at 为准，
            // WM_TIMER 到期后由界面调用 force_reboot_now；可避免 shutdown /a 重排竞态与预排失败后永远停在 00。
            let _ = finish_direct_success(prog, task.reboot_after);
            Ok(())
        }
        Err(e) => {
            let msg = if let Ok(mut g) = prog.lock() {
                let msg = failure_with_log_path(&e, &g.log_path);
                g.err = Some(msg.clone());
                g.msg = msg.clone();
                g.reboot_at = None;
                msg
            } else {
                e.clone()
            };
            crate::log::error("pe", &format!("部署失败：{msg}"));
            Err(msg)
        }
    }
}

/// PE 公共流程。`prog = None` 为无界面（纯后台），`Some` 为带界面；
/// 两者只差「进度是否回写」与重启延时（后台 5s / 界面 10s 留画面）。
fn pe_run(prog: Option<std::sync::Arc<std::sync::Mutex<PeProgress>>>) -> i32 {
    // GUI 完成屏留 60 秒倒计时；无界面（日志/脚本）仍用 5 秒。
    let delay = if prog.is_some() {
        GUI_REBOOT_DELAY_SECS
    } else {
        5
    };
    let Some((store, task_path, task)) = find_task() else {
        let _ = std::fs::write(
            "X:\\palingenesis-pe-error.txt",
            "找不到任何分区上的 \\Palingenesis\\task.json\n",
        );
        if let Some(p) = &prog {
            if let Ok(mut g) = p.lock() {
                g.phase = 0;
                g.err = Some("找不到 task.json（存储分区没挂上？）".into());
                g.msg = "找不到 task.json".into();
            }
        }
        return 2;
    };
    if let Some(p) = &prog {
        if let Ok(mut g) = p.lock() {
            g.image_name = task
                .image_rel
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&task.image_rel)
                .to_string();
            g.target = format!(
                "磁盘 {} · 分区 {}{}",
                task.target_disk,
                task.target_part,
                if task.target_vol.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", task.target_vol)
                }
            );
            g.store = format!("{store}:");
            apply_task_identity(&mut g, &task);
        }
    }
    let logs = format!("{store}:\\Palingenesis\\logs");
    let _ = std::fs::create_dir_all(&logs);
    let stamp = crate::now_local();
    let log_path = format!(
        "{logs}\\pe-{:04}{:02}{:02}-{:02}{:02}.log",
        stamp.0, stamp.1, stamp.2, stamp.3, stamp.4
    );
    // 统一日志：本机每日 + 存储分区每日 + 本次运行的 pe-*.log
    crate::log::init();
    // 详细程度由桌面侧写进 task.json，PE 里沿用同一个设置
    crate::log::set_verbosity(task.log_level);
    crate::log::set_mirror_dir(Some(logs.clone()));
    crate::log::set_session_file(Some(log_path.clone()));
    if let Some(p) = &prog {
        if let Ok(mut g) = p.lock() {
            g.log_path = log_path.clone();
        }
    }
    let sink = prog.clone();
    let mut log = move |s: &str| {
        for line in s.lines() {
            if !line.trim().is_empty() {
                crate::log::info("pe", line);
            }
        }
        if let Some(p) = &sink {
            if let Ok(mut g) = p.lock() {
                for line in s.lines() {
                    if !line.trim().is_empty() {
                        g.log.push(line.to_string());
                    }
                }
                if g.log.len() > 500 {
                    let cut = g.log.len() - 500;
                    g.log.drain(0..cut);
                }
            }
        }
    };

    crate::log::info("deploy", "开始部署（PE）");
    log(&format!("task = {task_path}"));
    log(&format!(
        "mode = {} · target = 磁盘{} 分区{} · uefi={} · 日志 {log_path}",
        task.mode, task.target_disk, task.target_part, task.uefi
    ));
    crate::log::info(
        "deploy",
        &format!(
            "镜像 {} #{} · 目标 磁盘{} 分区{}（签名 {:#x} · ESP {:?}）",
            task.image_rel,
            task.image_index,
            task.target_disk,
            task.target_part,
            task.disk_sig,
            task.esp_part
        ),
    );
    if let Some(p) = &prog {
        if let Ok(mut g) = p.lock() {
            g.phase = 0;
            g.pct = 0.0;
            g.msg = "核对磁盘签名…".into();
            g.log.push("PE 环境就绪，开始部署".into());
        }
    }

    if task.mode == "diagnostic" {
        diag(store, &task, &mut log);
        if let Some(p) = &prog {
            if let Ok(mut g) = p.lock() {
                g.done = true;
                g.phase = 3;
                g.pct = 100.0;
                g.msg = format!("诊断完成，{delay} 秒后重启");
                g.reboot_at = task.reboot_after.then(|| {
                    std::time::Instant::now() + std::time::Duration::from_secs(delay as u64)
                });
            }
        }
        if task.reboot_after && prog.is_none() {
            log(&format!("诊断完成，{delay} 秒后重启"));
            reboot_delayed(delay);
        }
        return 0;
    }

    match deploy_inner(store, &task, &mut log, prog.as_ref()) {
        Ok(()) => {
            log("== 部署完成 ==");
            // P2-02：成功完成后删除任务文件，避免 task.json 在盘上长期留存。
            match std::fs::remove_file(&task_path) {
                Ok(()) => log("已删除本次 task.json"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log(&format!("[!] 删除 task.json 失败：{e}")),
            }
            let _ = std::fs::write(format!("{store}:\\Palingenesis\\pe-ok.txt"), "ok\n");
            let tail = if task.reboot_after {
                format!("部署完成，{delay} 秒后自动重启")
            } else {
                "部署完成，可手动重启".to_string()
            };
            if let Some(p) = &prog {
                if let Ok(mut g) = p.lock() {
                    g.done = true;
                    g.phase = 3;
                    g.pct = 100.0;
                    g.msg = tail.clone();
                    g.log.push(format!("== {tail} =="));
                    g.reboot_at = task.reboot_after.then(|| {
                        std::time::Instant::now() + std::time::Duration::from_secs(delay as u64)
                    });
                }
            }
            if task.reboot_after && prog.is_none() {
                // 无界面路径仍直接排程；GUI 的 60 秒倒计时由界面 WM_TIMER 到期调用 force_reboot_now。
                reboot_delayed(delay);
            }
            0
        }
        Err(e) => {
            let msg = failure_with_log_path(&e, &log_path);
            log(&format!("== 失败：{msg} =="));
            crate::log::error("pe", &format!("部署失败：{msg}"));
            let _ = std::fs::write(
                format!("{store}:\\Palingenesis\\pe-fail.txt"),
                format!("{msg}\n"),
            );
            if let Some(p) = &prog {
                if let Ok(mut g) = p.lock() {
                    g.err = Some(msg.clone());
                    g.msg = msg;
                    g.reboot_at = None;
                }
            }
            1
        }
    }
}

/// 读 wimlib 的进度行（形如「Applying image 1 (0/1) 12% done」），取出百分比。
fn parse_pct(line: &str) -> Option<f32> {
    let i = line.find('%')?;
    let head = &line[..i];
    let digits: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse::<f32>().ok()
}

/// 目标卷剩余可用字节（按已用空间估算真实写入进度）。
fn free_bytes(vol: char) -> Option<u64> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = format!("{vol}:\\")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut total = 0u64;
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            None,
            Some(&mut total),
            Some(&mut free),
        )
    }
    .is_ok()
    .then_some(free)
}

/// 本次应用使用的独立暂存目录（与目标卷根同卷：成功后再 rename 合并，失败只清理它）。
fn apply_staging_dir(target: char) -> PathBuf {
    PathBuf::from(format!("{target}:\\$PalApply-{}", std::process::id()))
}

/// 暂存目录守卫：没有成功合并到卷根前，离开作用域时整目录删除，不在目标卷根留下半成品。
struct StagingDir {
    path: PathBuf,
    cleanup: bool,
}

impl StagingDir {
    fn create(target: char) -> Result<Self, String> {
        let path = apply_staging_dir(target);
        if std::fs::symlink_metadata(&path).is_ok() {
            std::fs::remove_dir_all(&path)
                .map_err(|e| format!("清理残留暂存目录 {} 失败：{e}", path.display()))?;
        }
        std::fs::create_dir_all(&path)
            .map_err(|e| format!("创建映像暂存目录 {} 失败：{e}", path.display()))?;
        Ok(Self {
            path,
            cleanup: true,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// 解压成功后把暂存内容合并进卷根，并解除守卫的清理职责。
    fn into_root(mut self, root: &Path) -> Result<(), String> {
        promote_staged_tree(&self.path, root)?;
        self.cleanup = false;
        Ok(())
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// 删除目标位置上已有的文件/目录（只读属性先清掉再重试一次）。不存在视为成功。
fn remove_existing_destination(dst: &Path) -> Result<(), String> {
    let md = match std::fs::symlink_metadata(dst) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取 {} 失败：{e}", dst.display())),
    };
    let attempt = || {
        if md.is_dir() {
            std::fs::remove_dir_all(dst)
        } else {
            std::fs::remove_file(dst)
        }
    };
    if attempt().is_ok() {
        return Ok(());
    }
    let mut perms = md.permissions();
    if perms.readonly() {
        // Windows 上只读位就是文件属性；这里必须明确清掉才能覆盖只读文件。
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(dst, perms);
    }
    attempt().map_err(|e| format!("覆盖 {} 失败：{e}", dst.display()))
}

/// 把单个暂存项移动到卷根的目标位置：同名目录递归合并，同名文件/目录覆盖。
fn move_merge_entry(src: &Path, dst: &Path) -> Result<(), String> {
    let md =
        std::fs::symlink_metadata(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
    let dst_is_dir = std::fs::symlink_metadata(dst)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if md.is_dir() && dst_is_dir {
        // 跳过格式化时卷根可能已有旧目录：逐项合并覆盖，不整目录删除用户数据。
        let entries =
            std::fs::read_dir(src).map_err(|e| format!("读取目录 {} 失败：{e}", src.display()))?;
        for ent in entries {
            let ent = ent.map_err(|e| format!("遍历 {} 失败：{e}", src.display()))?;
            move_merge_entry(&ent.path(), &dst.join(ent.file_name()))?;
        }
        std::fs::remove_dir(src).map_err(|e| format!("删除空目录 {} 失败：{e}", src.display()))?;
        return Ok(());
    }
    if std::fs::symlink_metadata(dst).is_ok() {
        remove_existing_destination(dst)?;
    }
    std::fs::rename(src, dst)
        .map_err(|e| format!("移动 {} → {} 失败：{e}", src.display(), dst.display()))
}

/// 把暂存目录下的所有顶层项合并移动到目标卷根，最后删除空的暂存目录。
/// 只做同一卷内的 rename（不复制数据），保留 wimlib 写出的属性和 ACL。
fn promote_staged_tree(staging: &Path, root: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(staging)
        .map_err(|e| format!("读取暂存目录 {} 失败：{e}", staging.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| format!("遍历暂存目录失败：{e}"))?;
        move_merge_entry(&ent.path(), &root.join(ent.file_name()))?;
    }
    std::fs::remove_dir(staging)
        .map_err(|e| format!("删除暂存目录 {} 失败：{e}", staging.display()))?;
    Ok(())
}

/// stderr 读取线程体：wimlib 用 \r 刷新，按 \r / \n 都切；
/// 管道读到 EOF 后把最后不带换行的尾行也发出去（否则最后一错误行会丢）。
fn pump_stderr<R: std::io::Read>(mut err: R, tx: std::sync::mpsc::Sender<String>) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match err.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        while let Some(pos) = buf.iter().position(|b| *b == b'\r' || *b == b'\n') {
            let raw: Vec<u8> = buf.drain(..=pos).collect();
            let line = crate::decode_console(&raw);
            if !line.is_empty() {
                let _ = tx.send(line);
            }
        }
    }
    let tail = crate::decode_console(&buf);
    if !tail.is_empty() {
        let _ = tx.send(tail);
    }
}

/// 子进程守卫：任何提前返回 / panic 展开时都 kill + wait，错误路径不会留下还在写盘的 wimlib。
struct ChildGuard {
    child: std::process::Child,
    reaped: bool,
}

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self {
            child,
            reaped: false,
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let r = self.child.try_wait()?;
        if r.is_some() {
            self.reaped = true;
        }
        Ok(r)
    }

    /// 等待出错 / 需要中止时：先 kill 再 wait 回收，缺一不可。
    fn kill_and_wait(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

/// 命令行应用（回退路径）：解压到 `dest`（独立暂存目录），保留进度估算与 --ref 分卷逻辑。
/// 子进程退出后 join stderr reader 收完最后一行，再决定成败；错误路径一律 kill + wait。
#[allow(clippy::too_many_arguments)]
fn run_wimlib_cli_apply(
    exe: &str,
    image: &str,
    parts: &[String],
    index: u32,
    dest: &str,
    target: char,
    total: u64,
    free0: u64,
    log: &mut dyn FnMut(&str),
    prog: &mut dyn FnMut(f32, &str),
) -> Result<(), String> {
    use std::process::Stdio;
    use std::sync::mpsc;

    let mut c = Command::new(exe);
    crate::hide_console(&mut c);
    let mut args: Vec<String> = vec![
        "apply".into(),
        image.into(),
        index.to_string(),
        dest.to_string(),
        "--check".into(),
    ];
    for part in parts {
        if !part.eq_ignore_ascii_case(image) {
            args.push(format!("--ref={part}"));
        }
    }
    c.args(&args).stdout(Stdio::null()).stderr(Stdio::piped());
    let child = c
        .spawn()
        .map_err(|e| format!("启动 wimlib-imagex 失败：{e}"))?;
    let mut guard = ChildGuard::new(child);
    let err = match guard.child.stderr.take() {
        Some(e) => e,
        None => {
            guard.kill_and_wait();
            return Err("读不到 wimlib 输出".to_string());
        }
    };

    let (tx, rx) = mpsc::channel::<String>();
    let mut reader = Some(std::thread::spawn(move || pump_stderr(err, tx)));

    let mut pct = 0.0f32;
    let mut last_written = 0u64;
    let mut last_at = std::time::Instant::now();
    loop {
        // 用户取消了部署：立刻杀掉 wimlib 子进程并 wait，不能等它把整个镜像应用完。
        if pe_cancel_requested() {
            guard.kill_and_wait();
            if let Some(h) = reader.take() {
                let _ = h.join();
            }
            while let Ok(line) = rx.try_recv() {
                log(&line);
            }
            return Err("已取消部署：已停止应用映像".to_string());
        }
        // 1) 有输出就显示（状态行 + 顺带的百分比）
        if let Ok(line) = rx.recv_timeout(std::time::Duration::from_millis(250)) {
            log(&line);
            if let Some(p) = parse_pct(&line) {
                if p > pct {
                    pct = p;
                }
            }
            prog(pct, &line);
        }
        // 2) 轮询目标卷：已用空间增量 = 已写入（暂存目录在同一目标卷，读数含义不变）
        if total > 0 {
            if let Some(free) = free_bytes(target) {
                if free <= free0 {
                    let written = free0 - free;
                    let p = (written as f64 / total as f64 * 100.0).clamp(0.0, 99.0) as f32;
                    if p > pct {
                        pct = p;
                    }
                    let now = std::time::Instant::now();
                    let dt = now.duration_since(last_at).as_secs_f32().max(0.05);
                    let speed = written.saturating_sub(last_written) as f32 / 1024.0 / 1024.0 / dt;
                    last_written = written;
                    last_at = now;
                    let msg = format!(
                        "已写入 {:.2} GB / {:.2} GB · {:.0} MB/s",
                        written as f64 / 1073741824.0,
                        total as f64 / 1073741824.0,
                        speed
                    );
                    prog(pct, &msg);
                }
            }
        }
        // 3) 结束？
        match guard.try_wait() {
            Ok(Some(status)) => {
                // 关键：先 join reader，让 stderr 管道读到 EOF 并把最后一行（可能不带换行）
                // 发进 channel；然后才把 channel 里剩余的所有行收完，不能只 try_recv 抢跑。
                if let Some(h) = reader.take() {
                    let _ = h.join();
                }
                while let Ok(line) = rx.try_recv() {
                    log(&line);
                    if let Some(p) = parse_pct(&line) {
                        if p > pct {
                            pct = p;
                        }
                    }
                }
                log(&format!("wimlib 退出码 {}", status.code().unwrap_or(-1)));
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "应用映像失败：wimlib 返回非 0（退出码 {}）",
                        status.code().unwrap_or(-1)
                    ))
                };
            }
            Ok(None) => {}
            Err(e) => {
                // 等待失败：kill + wait 回收子进程，再 join reader 收尾，最后返回错误。
                guard.kill_and_wait();
                if let Some(h) = reader.take() {
                    let _ = h.join();
                }
                while let Ok(line) = rx.try_recv() {
                    log(&line);
                }
                return Err(format!("等待 wimlib 失败：{e}"));
            }
        }
    }
}

/// 应用映像并实时上报进度。
/// wimlib 在管道里**不打进度百分比**（只打警告/错误），所以进度靠轮询目标卷已用空间估算，
/// 输出行只用来显示"当前在做什么"。这样即使换镜像、换 PE 也一定有真实进度。
///
/// P1-01：库解压和命令行回退都先写目标卷上的独立暂存目录，成功后才合并进卷根；
/// 库失败只清理暂存目录再回退，不会把半成品留在目标卷根。命令行子进程由 ChildGuard 守卫，
/// 错误路径 kill + wait；退出代码后 join stderr reader 收完最后一行。
fn apply_image_streaming(
    image: &str,
    parts: &[String],
    index: u32,
    target: char,
    log: &mut dyn FnMut(&str),
    prog: &mut dyn FnMut(f32, &str),
    shared: &std::sync::Arc<std::sync::Mutex<PeProgress>>,
) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let total = crate::wim::probe(image)
        .ok()
        .and_then(|f| f.images.into_iter().find(|i| i.index == index))
        .and_then(|i| i.bytes)
        .unwrap_or(0);
    log(&format!(
        "镜像未压缩大小 = {} MB",
        if total > 0 { total / 1024 / 1024 } else { 0 }
    ));

    // 首选：wimlib **库**直接解压；进度由独立线程每 200ms 采样「本进程已写入字节」，
    // 不依赖 wimlib 多久回调一次，界面一定在动。
    if total > 0 {
        match StagingDir::create(target) {
            Ok(staging) => {
                let base = crate::wim::process_write_bytes().unwrap_or(0);
                let free0 = free_bytes(target).unwrap_or(0);
                let stop = std::sync::Arc::new(AtomicBool::new(false));
                let mon = {
                    let stop = stop.clone();
                    let shared = shared.clone();
                    std::thread::spawn(move || {
                        let mut last = 0u64;
                        let mut last_at = std::time::Instant::now();
                        let mut last_bucket = 0u32;
                        while !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            // 主指标：本进程写入字节；兜底：目标卷已用空间（防某些 PE 里 IO 计数不准）
                            let by_io = crate::wim::process_write_bytes()
                                .map(|w| w.saturating_sub(base))
                                .unwrap_or(0);
                            let by_disk = match free_bytes(target) {
                                Some(f) if free0 > f => free0 - f,
                                _ => 0,
                            };
                            let done = by_io.max(by_disk).min(total);
                            if done <= last {
                                continue;
                            }
                            let now = std::time::Instant::now();
                            let dt = now.duration_since(last_at).as_secs_f32();
                            let sp = done.saturating_sub(last) as f32 / 1048576.0 / dt.max(0.05);
                            last = done;
                            last_at = now;
                            let pct = (done as f64 / total as f64 * 100.0).min(99.5) as f32;
                            if let Ok(mut g) = shared.lock() {
                                g.phase = 1;
                                g.pct = pct;
                                g.msg = format!(
                                    "已写入 {:.2} GB / {:.2} GB · {:.0} MB/s",
                                    done as f64 / 1073741824.0,
                                    total as f64 / 1073741824.0,
                                    sp
                                );
                            }
                            // 每跨过一个刻度记一条（标准 25%、详细 10%），便于事后对齐时间线
                            let step = if crate::log::verbosity() >= 1 {
                                10.0
                            } else {
                                25.0
                            };
                            let bucket = (pct / step) as u32;
                            if bucket > last_bucket {
                                last_bucket = bucket;
                                crate::log::info(
                                    "deploy",
                                    &format!(
                                        "应用映像 {}%（已写 {:.2} GB / {:.2} GB）",
                                        (bucket as f32 * step) as i32,
                                        done as f64 / 1073741824.0,
                                        total as f64 / 1073741824.0
                                    ),
                                );
                            }
                        }
                    })
                };
                let staging_text = staging.path().to_string_lossy().to_string();
                // 只保留一种进度来源：下方监控线程轮询写入字节；库解压不注册空回调，
                // 避免 wimlib 每个进度事件都做一次 GetProcessIoCounters 系统调用。
                let r =
                    crate::wim::extract_image_parts(image, parts, index, &staging_text, &PE_CANCEL);
                stop.store(true, Ordering::Relaxed);
                let _ = mon.join();
                check_pe_cancel()?;
                match r {
                    Ok(()) => {
                        match staging.into_root(Path::new(&format!("{target}:\\"))) {
                            Ok(()) => {
                                log("wimlib 库解压完成（进度来自本进程写入字节）");
                                prog(100.0, "映像应用完成");
                                return Ok(());
                            }
                            Err(e) => log(&format!(
                                "[!] 库解压完成但合并到目标卷根失败（暂存目录已清理），改用命令行方式：{e}"
                            )),
                        }
                    }
                    Err(e) => log(&format!(
                        "[!] 库解压失败（暂存目录已清理），改用命令行方式：{e}"
                    )),
                }
            }
            Err(e) => log(&format!("[!] 无法创建映像暂存目录，改用命令行方式：{e}")),
        }
    }

    let exe = crate::backup::wimlib_exe().ok_or_else(|| "找不到 wimlib-imagex.exe".to_string())?;
    let free0 = free_bytes(target).unwrap_or(0);
    // 命令行回退同样解压到独立暂存目录；失败时 StagingDir 的 Drop 只删暂存，不留半成品。
    let staging = StagingDir::create(target).map_err(|e| format!("无法创建映像暂存目录：{e}"))?;
    let staging_text = staging.path().to_string_lossy().to_string();
    run_wimlib_cli_apply(
        &exe,
        image,
        parts,
        index,
        &staging_text,
        target,
        total,
        free0,
        log,
        prog,
    )?;
    staging.into_root(Path::new(&format!("{target}:\\")))?;
    log("wimlib 命令行应用完成");
    prog(100.0, "映像应用完成");
    Ok(())
}

/// 目标盘签名匹配：优先使用任务记录的盘号；序号漂移时只能自动定位到唯一一块同签名磁盘。
fn select_target_disk(
    disks: &[crate::hw::DiskInfo],
    requested: u32,
    wanted_sig: u32,
    sig_of: &dyn Fn(u32) -> Option<u32>,
) -> Result<u32, String> {
    if sig_of(requested) == Some(wanted_sig) && disks.iter().any(|d| d.index == requested) {
        return Ok(requested);
    }
    let mut matches: Vec<u32> = disks
        .iter()
        .filter(|d| sig_of(d.index) == Some(wanted_sig))
        .map(|d| d.index)
        .collect();
    matches.sort_unstable();
    matches.dedup();
    match matches.as_slice() {
        [only] => Ok(*only),
        [] => Err(format!(
            "目标磁盘签名不匹配（任务 {wanted_sig:#x}，找不到可确认的磁盘）；已中止，未做任何修改"
        )),
        _ => Err(format!(
            "发现 {} 块磁盘具有相同签名 {wanted_sig:#x}，无法唯一确认目标，已中止",
            matches.len()
        )),
    }
}

/// 在格式化前按 offset + size 找回目标分区，并校验 diskpart 序号与 ESP 身份。
fn validate_target_layout(disk: &crate::hw::DiskInfo, task: &Task) -> Result<(), String> {
    if disk.layout_failed {
        return Err(format!(
            "磁盘 {} 的分区表读取失败，无法确认目标分区，已中止",
            disk.index
        ));
    }
    let Some(idx) = disk
        .parts
        .iter()
        .position(|p| p.offset == task.target_offset && p.size == task.target_size)
    else {
        return Err(format!(
            "目标分区身份不匹配：磁盘 {} 上找不到 offset={} size={} 的分区（分区表可能已变化），已中止",
            disk.index, task.target_offset, task.target_size
        ));
    };
    let part = &disk.parts[idx];
    let number = if part.number > 0 {
        part.number
    } else {
        idx as u32 + 1
    };
    if number != task.target_part {
        return Err(format!(
            "目标分区序号不匹配：任务为 {}，同一位置的实际序号为 {number}，已中止",
            task.target_part
        ));
    }
    if task.uefi && task.add_boot {
        let Some(esp) = task.esp_part else {
            return Err("UEFI 任务缺少 ESP 分区序号".into());
        };
        let esp_ok = disk.parts.iter().enumerate().any(|(i, p)| {
            p.kind == crate::hw::PartKind::Esp
                && if p.number > 0 { p.number } else { i as u32 + 1 } == esp
        });
        if !esp_ok {
            return Err(format!(
                "ESP 分区身份不匹配：磁盘 {} 上找不到序号为 {esp} 的 EFI 分区，已中止",
                disk.index
            ));
        }
    }
    Ok(())
}

/// 核对分卷齐全，并用 wimlib 元数据确认没有缺后面的卷。
fn validate_swm_set(parts: &[String]) -> Result<(), String> {
    if parts.is_empty() {
        return Err("分卷镜像没有可用文件".into());
    }
    if parts.len() == 1 {
        return Err("分卷镜像只找到首卷，缺少其余分卷".into());
    }
    for p in parts {
        if !Path::new(p).is_file() {
            return Err(format!("镜像分卷不存在：{p}"));
        }
    }
    let w = crate::wim::probe_parts(parts).map_err(|e| format!("分卷镜像无法读取：{e}"))?;
    if let Some((_, total)) = w.part {
        if total as usize > parts.len() {
            return Err(format!(
                "分卷镜像不完整：需要 {total} 卷，只找到 {} 卷",
                parts.len()
            ));
        }
    }
    Ok(())
}

/// 在格式化前准备镜像路径：SWM 列出全部卷并验证齐全；单卷返回首文件。
fn prepare_image_parts(store: char, task: &Task, image_path: &str) -> Result<Vec<String>, String> {
    match task.image_kind.as_str() {
        "iso" => Ok(vec![image_path.to_string()]),
        "wim" | "esd" => Ok(vec![image_path.to_string()]),
        "swm" => {
            let parts: Vec<String> = if task.image_parts.is_empty() {
                crate::images::swm_parts(image_path)
            } else {
                let root = format!("{store}:");
                task.image_parts
                    .iter()
                    .map(|rel| format!("{root}{rel}"))
                    .collect()
            };
            if !parts.iter().any(|p| p.eq_ignore_ascii_case(image_path)) {
                return Err(format!("分卷清单不包含首卷 {image_path}，已中止"));
            }
            validate_swm_set(&parts)?;
            Ok(parts)
        }
        other => Err(format!("不支持的镜像类型：{other}")),
    }
}

/// 单个分区的 BitLocker 安全检查结果（fail-closed）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitlockerPartState {
    /// 明确探测到未加密 / 已完整解密
    Unencrypted,
    /// 已加密（即使当前可访问 / 临时解锁也算）
    Encrypted,
    /// 已加密且不可访问（未解锁）
    Locked,
    /// 状态未知（读取失败 / 组件不可用 / 探测返回 None）
    Unknown,
}

/// 判定单个分区的 BitLocker 状态：只有 `Some(false)` 且未锁定才算明确未加密。
pub fn classify_bitlocker_part(p: &crate::hw::PartInfo) -> BitlockerPartState {
    if p.locked {
        return BitlockerPartState::Locked;
    }
    match p.bitlocker {
        Some(false) => BitlockerPartState::Unencrypted,
        Some(true) => BitlockerPartState::Encrypted,
        None => BitlockerPartState::Unknown,
    }
}

/// 部署前 BitLocker 检查报告（日志 + 失败原因；`error == None` 才允许继续）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeployBitlockerCheck {
    pub logs: Vec<String>,
    pub error: Option<String>,
}

impl DeployBitlockerCheck {
    pub fn passed(&self) -> bool {
        self.error.is_none()
    }
}

fn normalize_target_vol(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return "C:".to_string();
    }
    let mut it = t.chars();
    if let Some(c) = it.next() {
        if c.is_ascii_alphabetic() {
            let rest: String = it.collect();
            if rest.is_empty() || rest == ":" {
                return format!("{}:", c.to_ascii_uppercase());
            }
        }
    }
    t.to_string()
}

fn bitlocker_part_label(p: &crate::hw::PartInfo) -> String {
    if let Some(c) = p.letter {
        format!("{}:", c.to_ascii_uppercase())
    } else if p.kind == crate::hw::PartKind::Esp {
        if p.number > 0 {
            format!("ESP(分区{})", p.number)
        } else {
            "ESP".to_string()
        }
    } else if p.number > 0 {
        format!("分区{}", p.number)
    } else {
        "未编号分区".to_string()
    }
}

fn bitlocker_fail(
    mut out: DeployBitlockerCheck,
    detail: &str,
    target_vol: &str,
) -> DeployBitlockerCheck {
    out.logs.push(format!(
        "BitLocker 检查未通过：{detail}，立即停止部署，不执行格式化 {target_vol}，不写入映像，不修改引导"
    ));
    out.logs
        .push("部署已中止：可直接安全重启并回到原系统".to_string());
    out.error = Some(format!(
        "先检查后格式化：BitLocker 检查未通过（{detail}），已立即停止，未格式化 {target_vol}、未写入映像、未修改引导，可安全重启回到原系统"
    ));
    out
}

/// 部署前强制安全检查（纯逻辑，便于单测）：
/// 检查目标磁盘与镜像/依赖存储磁盘上的所有分区（跳过 MSR），
/// 任一目标/依赖分区未明确「未加密且已完整解密」即 fail-closed 返回错误。
/// 必须在任何格式化 / 写目标分区 / 改引导之前调用，且不可被任务字段覆盖或跳过。
pub fn evaluate_deploy_bitlocker(
    disks: &[crate::hw::DiskInfo],
    task: &Task,
    store: char,
) -> DeployBitlockerCheck {
    let target_vol = normalize_target_vol(&task.target_vol);
    let mut out = DeployBitlockerCheck::default();
    out.logs.push(
        "规则：先检查、后格式化，检查不通过立即停止，不执行格式化".to_string(),
    );

    let Some(target_disk) = disks.iter().find(|d| d.index == task.target_disk) else {
        return bitlocker_fail(
            out,
            &format!("找不到目标磁盘 {}（无法确认分区 BitLocker 状态）", task.target_disk),
            &target_vol,
        );
    };
    if target_disk.layout_failed {
        return bitlocker_fail(
            out,
            &format!("磁盘 {} 的分区表读取失败，无法确认 BitLocker 状态", target_disk.index),
            &target_vol,
        );
    }
    let target_matches: Vec<usize> = target_disk
        .parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.offset == task.target_offset && p.size == task.target_size)
        .map(|(i, _)| i)
        .collect();
    let target_idx = match target_matches.as_slice() {
        [only] => *only,
        [] => {
            return bitlocker_fail(
                out,
                &format!(
                    "目标分区身份不匹配：磁盘 {} 上找不到 offset={} size={} 的分区",
                    target_disk.index, task.target_offset, task.target_size
                ),
                &target_vol,
            );
        }
        _ => {
            return bitlocker_fail(
                out,
                &format!(
                    "目标分区身份不唯一：磁盘 {} 上有多处分区匹配 offset={} size={}",
                    target_disk.index, task.target_offset, task.target_size
                ),
                &target_vol,
            );
        }
    };
    let target_part = &target_disk.parts[target_idx];
    let target_label = bitlocker_part_label(target_part);
    out.logs.push(format!(
        "核对目标磁盘与分区身份：磁盘 {} · {}（目标）",
        target_disk.index, target_label
    ));

    // 存储卷：以 PE 内实际读到 task.json 的盘符为准，必须能在磁盘布局中唯一对应到分区。
    let store_up = store.to_ascii_uppercase();
    let store_matches: Vec<(&crate::hw::DiskInfo, usize, &crate::hw::PartInfo)> = disks
        .iter()
        .flat_map(|d| {
            d.parts
                .iter()
                .enumerate()
                .filter(|(_, p)| p.letter.map(|c| c.to_ascii_uppercase()) == Some(store_up))
                .map(move |(i, p)| (d, i, p))
        })
        .collect();
    let (store_disk, store_idx, store_part) = match store_matches.as_slice() {
        [only] => {
            let (d, i, p) = *only;
            (d, i, p)
        }
        [] => {
            return bitlocker_fail(
                out,
                &format!("无法确认存储卷 {store_up}: 的分区归属（状态未知）"),
                &target_vol,
            );
        }
        _ => {
            return bitlocker_fail(
                out,
                &format!("存储卷 {store_up}: 在磁盘布局中对应多个分区，身份不唯一"),
                &target_vol,
            );
        }
    };
    let store_label = bitlocker_part_label(store_part);
    out.logs.push(format!(
        "核对镜像/依赖存储卷：磁盘 {} · {}（存储）",
        store_disk.index, store_label
    ));
    if target_disk.index == store_disk.index && target_idx == store_idx {
        return bitlocker_fail(
            out,
            &format!(
                "存储卷 {store_up}: 与目标分区是同一个分区，格式化会清除镜像/依赖文件，已阻止"
            ),
            &target_vol,
        );
    }

    let mut disk_ids = vec![target_disk.index, store_disk.index];
    disk_ids.sort_unstable();
    disk_ids.dedup();

    for disk in disks.iter().filter(|d| disk_ids.contains(&d.index)) {
        if disk.layout_failed {
            return bitlocker_fail(
                out,
                &format!("磁盘 {} 的分区表读取失败，无法确认 BitLocker 状态", disk.index),
                &target_vol,
            );
        }
        for (i, p) in disk.parts.iter().enumerate() {
            // MSR 无文件系统 / 不可加密，探测结果恒为 None，不属于待用分区。
            if p.kind == crate::hw::PartKind::Msr {
                continue;
            }
            let label = bitlocker_part_label(p);
            let role = if disk.index == target_disk.index && i == target_idx {
                "（目标）"
            } else if disk.index == store_disk.index && i == store_idx {
                "（存储）"
            } else {
                ""
            };
            match classify_bitlocker_part(p) {
                BitlockerPartState::Unencrypted => {
                    out.logs.push(format!(
                        "BitLocker 检查：{label}{role} 未加密且已完整解密，可以继续"
                    ));
                }
                BitlockerPartState::Encrypted => {
                    let detail = format!(
                        "{label}{role} 仍处于加密状态（可访问不等于未加密，临时解锁不等于已解密）"
                    );
                    out.logs.push(format!("BitLocker 检查：{detail}"));
                    return bitlocker_fail(out, &detail, &target_vol);
                }
                BitlockerPartState::Locked => {
                    let detail = format!("{label}{role} 处于锁定状态（未解锁）");
                    out.logs.push(format!("BitLocker 检查：{detail}"));
                    return bitlocker_fail(out, &detail, &target_vol);
                }
                BitlockerPartState::Unknown => {
                    let detail = format!(
                        "{label}{role} BitLocker 状态未知（读取失败或组件不可用），不能猜测为未解锁或未加密"
                    );
                    out.logs.push(format!("BitLocker 检查：{detail}"));
                    return bitlocker_fail(out, &detail, &target_vol);
                }
            }
        }
    }
    out.logs.push(
        "BitLocker 检查通过：目标磁盘与镜像/依赖存储分区均无锁定卷".to_string(),
    );
    out
}

/// 把检查结果写入日志，并在失败时返回错误（不执行任何后续写操作）。
fn report_deploy_bitlocker(
    disks: &[crate::hw::DiskInfo],
    task: &Task,
    store: char,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let bl = evaluate_deploy_bitlocker(disks, task, store);
    for line in &bl.logs {
        log(line);
    }
    if let Some(e) = bl.error {
        Err(e)
    } else {
        Ok(())
    }
}

/// 每次调用都重新获取磁盘布局/卷状态快照后再做 BitLocker 预检，避免复用过期状态。
fn check_deploy_bitlocker_fresh(
    probe: impl FnOnce() -> Result<Vec<crate::hw::DiskInfo>, String>,
    task: &Task,
    store: char,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let disks = probe()?;
    report_deploy_bitlocker(&disks, task, store, log)
}

/// 部署主流程（PE 侧唯一实现）。`prog = None` 时不回写进度（无界面后台），
/// `Some` 时把阶段/百分比写进共享进度供界面读；阶段提示在详细档落盘。
fn deploy_inner(
    store: char,
    task: &Task,
    log: &mut dyn FnMut(&str),
    prog: Option<&std::sync::Arc<std::sync::Mutex<PeProgress>>>,
) -> Result<(), String> {
    let mut task = task.clone();
    // 本次安装密码只用于日志脱敏（不落盘到目标盘）；task.json 中的密码可能已被桌面侧
    // 移入受限暂存文件，因此在 apply_advanced_options 消费该文件前先只读收集。
    let mut stage_secrets: Vec<String> = Vec::new();
    if !task.install.password.is_empty() {
        stage_secrets.push(task.install.password.clone());
    }
    if let Some(pw) = crate::options::peek_staged_password(store) {
        if !pw.is_empty() && !stage_secrets.iter().any(|x| x == &pw) {
            stage_secrets.push(pw);
        }
    }
    let set = |phase: u8, pct: f32, msg: &str| {
        if let Some(p) = prog {
            if let Ok(mut g) = p.lock() {
                g.phase = phase;
                g.pct = pct;
                g.msg = msg.to_string();
            }
        }
        // 详细模式把每个阶段提示也落盘（标准模式只记关键节点，见下面 log(...)）
        if crate::log::verbosity() >= 1 {
            crate::log::info("pe.stage", &format!("[{phase}] {msg}"));
        }
    };

    check_pe_cancel()?;

    // 1. 磁盘签名 + 目标分区 offset/size/序号 + ESP 身份。
    set(0, 5.0, "核对目标磁盘与分区身份…");
    let (disks, _unidentified, _diag) = crate::hw::probe_disks_only();
    let target_disk = select_target_disk(&disks, task.target_disk, task.disk_sig, &|i| {
        crate::hw::disk_signature(i)
    })?;
    if target_disk != task.target_disk {
        log(&format!(
            "目标盘序号变化：任务 {} → 实际 {target_disk}（签名 {:#x} 唯一匹配）",
            task.target_disk, task.disk_sig
        ));
        task.target_disk = target_disk;
    }
    let disk = disks
        .iter()
        .find(|d| d.index == task.target_disk)
        .ok_or_else(|| format!("找不到磁盘 {} 的布局信息", task.target_disk))?;
    validate_target_layout(disk, &task)?;
    log("磁盘签名、目标分区 offset/size 与 ESP 身份校验通过");

    // 1.2 强制安全检查（先检查、后格式化）：在任何格式化 / 写目标分区 / 改引导之前，
    // 检查目标分区与镜像/依赖存储分区；检查不通过立即停止，绝不调用 format.com/diskpart。
    set(0, 7.0, "检查 BitLocker 解锁状态…");
    report_deploy_bitlocker(&disks, &task, store, log)?;

    // 1.3 安全检查通过后，才把用户选中的 .reg / 钩子 / F5 用户驱动暂存到存储分区。
    // 高级选项暂存失败只记录本项，不中止核心重装（后续执行时该项会按独立结果失败）。
    if let Err(e) = crate::options::stage_assets(store, &mut task, log) {
        log(&format!("[!] 暂存高级选项文件失败（不中止重装，本项将记为失败）：{e}"));
    }
    // WinPE 直接部署没有桌面准备阶段；在格式化前同样暂存软件主体，避免软件源目录位于
    // PE 内存盘（X:）或即将被清空的磁盘时，进入新系统后护航复制失败导致不执行清盘。
    if task.install.full_disk_wipe {
        if let Err(e) = stage_escort_source(store, &task, log) {
            log(&format!(
                "[!] 全盘护航软件主体暂存失败（不中止重装，后续护航项将失败）：{e}"
            ));
        }
    }
    if task.custom_drivers_staged {
        log("使用桌面阶段已暂存的用户驱动，PE 内不再删除重拷");
    } else {
        if let Err(e) = stage_custom_drivers(store, &task, log) {
            log(&format!("[!] 暂存 F5 用户驱动失败（不中止重装，本项将记为失败）：{e}"));
        }
        task.custom_drivers_staged = true;
    }

    // 1.5 镜像/分卷必须在格式化之前检查并挂载验证，避免清空目标盘后才发现缺文件。
    let store_root = format!("{store}:");
    let image_path = format!("{store_root}{}", task.image_rel);
    if !Path::new(&image_path).is_file() {
        return Err(format!("镜像不存在：{image_path}"));
    }
    let mut image_parts = prepare_image_parts(store, &task, &image_path)?;
    let mut wim_path = image_path.clone();
    let mut _iso: Option<crate::images::IsoImage> = None;
    if task.image_kind == "iso" {
        set(0, 9.0, "挂载 ISO 并检查镜像…");
        let m = crate::images::mount_install_iso(&image_path)?;
        let p = m.image.clone();
        if p.to_ascii_lowercase().ends_with(".swm") {
            image_parts = crate::images::swm_parts(&p);
            validate_swm_set(&image_parts)?;
        } else {
            image_parts = vec![p.clone()];
        }
        wim_path = p;
        _iso = Some(m);
    }

    check_pe_cancel()?;
    // 1.9 进入任何目标盘写操作之前重新探测最新磁盘/卷状态并再次 fail-closed 检查：
    // 检查后到格式化前可能经过暂存/镜像挂载等耗时步骤，不能复用旧快照。
    set(0, 18.0, "复核 BitLocker 解锁状态…");
    check_deploy_bitlocker_fresh(
        || {
            let (fresh, _unidentified, _diag) = crate::hw::probe_disks_only();
            let disk = fresh
                .iter()
                .find(|d| d.index == task.target_disk)
                .ok_or_else(|| {
                    format!(
                        "找不到目标磁盘 {}（复核 BitLocker 状态时磁盘布局发生变化），已中止",
                        task.target_disk
                    )
                })?;
            validate_target_layout(disk, &task)?;
            Ok(fresh)
        },
        &task,
        store,
        log,
    )?;
    // 2. 盘符 + 格式化
    set(0, 20.0, "给目标分区分配盘符…");
    let tletter = free_letter().ok_or_else(|| "没有空闲盘符".to_string())?;
    assign_partition(task.target_disk, task.target_part, tletter, log)?;
    log(&format!("目标分区 = {tletter}:"));
    if task.format_partition {
        set(0, 45.0, &format!("格式化 {tletter}: …"));
        if let Err(e) = format_partition(tletter, "Windows", log) {
            return Err(format!("格式化 {tletter}: 失败：{e}"));
        }
        log(&format!("已格式化 {tletter}:"));
        set(0, 100.0, &format!("{tletter}: 已格式化"));
    } else {
        log(&format!("按选项跳过格式化 {tletter}:（保留原有内容）"));
        set(0, 100.0, &format!("{tletter}: 已跳过格式化"));
    }

    // 3. 镜像路径已在上方验证；ISO 已挂载，SWM 已确认全部分卷。
    log(&format!("镜像 = {wim_path}"));

    check_pe_cancel()?;
    // 4. 应用（库解压 + IO 采样进度；库不可用时流式函数内部退回命令行）
    set(1, 0.0, "应用映像…");
    let shared = prog
        .cloned()
        .unwrap_or_else(|| std::sync::Arc::new(std::sync::Mutex::new(PeProgress::default())));
    apply_image_streaming(
        &wim_path,
        &image_parts,
        task.image_index,
        tletter,
        log,
        &mut |pct, line| {
            set(1, pct, line);
        },
        &shared,
    )?;
    check_pe_cancel()?;
    log("映像已应用");
    set(1, 100.0, "映像已应用");

    // 4.5 随包驱动 / F5 默认用户驱动离线注入（非核心：失败只记录本项，不中止重装）。
    // 若动态计划里有独立 driver_f5 项，则留到第 3 张卡由逐项事务执行；否则这里按随包驱动处理。
    let planned = crate::options::build_advanced_plan(&task);
    let has_driver_item = planned.iter().any(|i| i.id == "driver_f5");
    let mut driver_error: Option<String> = None;
    if !has_driver_item {
        set(1, 98.0, "注入驱动…");
        if let Err(e) = apply_offline_drivers(store, tletter, &task, log) {
            log(&format!("[!] 驱动注入失败（仅记录本项，不影响重装与重启）：{e}"));
            driver_error = Some(e);
        }
    }

    check_pe_cancel()?;

    // 5. 第 3 张卡：高级选项进度（仅 PE 内项 + PE 修复箱主体；G9 等进入系统后任务只登记等待）
    //    规则：第 2 步完成后，有勾选项先弹 60 秒最后确认；零勾选不弹窗、不生成计划。
    let mut adv_items = planned;
    let has_any = crate::options::has_any_advanced_items(&adv_items);
    let has_pe = crate::options::has_pe_advanced_items(&adv_items);
    let mut adv_state = if !has_any {
        AdvFlowState::NoOptions
    } else {
        AdvFlowState::Confirm
    };
    let publish_items = |prog: Option<&std::sync::Arc<std::sync::Mutex<PeProgress>>>,
                         items: &[crate::options::AdvItem],
                         state: AdvFlowState| {
        if let Some(p) = prog {
            if let Ok(mut g) = p.lock() {
                g.adv_items = items.to_vec();
                g.adv_state = state;
            }
        }
    };
    if !has_any {
        log("零高级选项：不生成高级选项计划，不弹出 60 秒最后确认；第 3 张卡标「无需执行」");
        set(2, 100.0, "无需执行（未选择高级选项）");
        publish_items(prog, &adv_items, AdvFlowState::NoOptions);
    } else if task.advanced_cancelled {
        for it in &mut adv_items {
            it.status = crate::options::AdvStatus::Skipped;
            it.detail = "跳过 · 用户取消高级选项".into();
        }
        log("高级选项已取消：跳过第 3 张卡与系统端登记任务，继续第 4 步重建引导");
        set(2, 100.0, "已取消高级选项");
        publish_items(prog, &adv_items, AdvFlowState::Cancelled);
        adv_state = AdvFlowState::Cancelled;
    } else if !has_pe {
        // 仅勾选了进入系统后任务（如 G9）：PE 内无需执行，不占 PE 进度。
        log("仅勾选进入系统后任务：PE 内无需执行，第 3 张卡标「无需执行」");
        for it in &mut adv_items {
            if it.phase == crate::options::AdvPhase::Postboot {
                it.status = crate::options::AdvStatus::Waiting;
            }
        }
        set(2, 100.0, "无需执行（进入系统后执行）");
        publish_items(prog, &adv_items, AdvFlowState::NoOptions);
        adv_state = AdvFlowState::NoOptions;
    } else {
        // 第 2 步后 60 秒最后确认（仅 GUI；无界面后台直接执行）。
        publish_items(prog, &adv_items, AdvFlowState::Confirm);
        if prog.is_some() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            if let Some(p) = prog {
                if let Ok(mut g) = p.lock() {
                    g.adv_confirm_at = Some(deadline);
                    g.phase = 2;
                    g.pct = 0.0;
                    g.msg = "高级选项待确认：60 秒后自动执行，可取消高级选项".into();
                }
            }
            log("等待高级选项最后确认（60 秒倒计时；可取消高级选项，取消后仍会重建引导）");
            loop {
                if pe_adv_cancel_requested() {
                    break;
                }
                if pe_adv_confirm_requested() || std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if let Some(p) = prog {
                if let Ok(mut g) = p.lock() {
                    g.adv_confirm_at = None;
                }
            }
        }
        if pe_adv_cancel_requested() {
            task.advanced_cancelled = true;
            for it in &mut adv_items {
                it.status = crate::options::AdvStatus::Skipped;
                it.detail = "跳过 · 用户取消高级选项".into();
            }
            log("用户取消高级选项：第 3 张卡标「已取消」，继续第 4 步重建引导");
            set(2, 100.0, "已取消高级选项");
            publish_items(prog, &adv_items, AdvFlowState::Cancelled);
            adv_state = AdvFlowState::Cancelled;
        } else {
            publish_items(prog, &adv_items, AdvFlowState::Running);
            set(2, 5.0, "执行 PE 内高级选项…");
            let mut on_fallback = || {
                set(2, 50.0, crate::options::REG_FALLBACK_RUNTIME_MSG);
            };
            let item_count = adv_items.iter().filter(|i| i.is_pe_item()).count().max(1);
            let mut done_n = 0usize;
            let sink = prog.cloned();
            let result_items = crate::options::apply_advanced_options(
                store,
                tletter,
                &task,
                log,
                &mut on_fallback,
                |it| {
                    if it.is_pe_item() && it.status != crate::options::AdvStatus::Running
                        && it.status != crate::options::AdvStatus::Pending
                    {
                        done_n = done_n.saturating_add(1);
                    }
                    let pct = (done_n as f32 / item_count as f32 * 100.0).min(100.0);
                    set(2, pct, &format!("{}：{}", it.name, it.detail));
                    if let Some(p) = &sink {
                        if let Ok(mut g) = p.lock() {
                            if let Some(slot) = g.adv_items.iter_mut().find(|x| x.id == it.id) {
                                *slot = it.clone();
                            } else {
                                g.adv_items.push(it.clone());
                            }
                            g.adv_state = AdvFlowState::Running;
                        }
                    }
                },
            );
            // 若驱动在应用映像阶段已处理但失败，把对应项标记为失败（仅记录本项）。
            let mut result_items = result_items;
            if let Some(err) = driver_error {
                if let Some(it) = result_items.iter_mut().find(|i| i.id == "driver_f5") {
                    it.status = crate::options::AdvStatus::Failed;
                    it.detail = "失败 · 已回退本项".into();
                    it.error = Some(err);
                }
            }
            adv_items = result_items;
            publish_items(prog, &adv_items, AdvFlowState::Done);
            if let Some(p) = prog {
                if let Ok(mut g) = p.lock() {
                    g.postboot_wait = adv_items
                        .iter()
                        .filter(|i| !i.is_pe_item())
                        .map(|i| format!("{} · {}", i.name, i.detail))
                        .collect();
                }
            }
            set(2, 100.0, "PE 内高级选项已进入终态");
        }
    }
    let _ = adv_state;

    check_pe_cancel()?;
    // 6. 第 4 张卡：bcdboot 重建新 Windows 引导（核心步骤）。
    //    必须在 PE 内高级选项（含 PE 修复箱主体）之后执行；PE 修复箱引导项可能被覆盖，
    //    以重建后的最终校验为准。
    if task.add_boot {
        set(3, 10.0, "准备 ESP…");
        let esp = if task.uefi {
            let p = task
                .esp_part
                .ok_or_else(|| "UEFI 任务缺少 ESP 分区序号".to_string())?;
            let s = free_letter().ok_or_else(|| "没有空闲盘符给 ESP".to_string())?;
            assign_partition(task.target_disk, p, s, log)?;
            log(&format!("ESP = {s}:"));
            Some(s)
        } else {
            None
        };
        set(3, 50.0, "bcdboot 重建引导…");
        if let Err(e) = rebuild_boot(&task, tletter, esp, log) {
            // 重建失败也要把本次自建的 PE 引导项清掉，否则重启还会回到 PE 死循环。
            // 第 3 张卡 PE 内高级选项结果保持完成，不改写为跳过。
            log("引导重建失败，清理本次自建的 PE 引导项与 PE 修复箱残留…");
            cleanup_pe_rescue(tletter, log);
            cleanup_boot(&task.bcd_guid, &task.ramdisk_guid, task.uefi, log);
            set(3, 100.0, "重建引导失败");
            return Err(e);
        }
        log("引导已重建");
        set(3, 90.0, "引导已重建");
    } else {
        log("按选项跳过引导重建（保留现有引导）");
        set(3, 90.0, "已跳过引导重建");
    }

    // 6.5 最终校验 PE 修复箱是否被第 4 步重建引导覆盖。
    let mut rescue_effective = false;
    if task.install.pe_rescue || task.pe_rescue_enabled {
        if let Some(it) = adv_items.iter_mut().find(|i| i.id == "pe_rescue") {
            if it.status == crate::options::AdvStatus::Done {
                if verify_pe_rescue(tletter, log) {
                    rescue_effective = true;
                    log("PE 修复箱最终校验通过：救援入口仍有效");
                } else {
                    it.status = crate::options::AdvStatus::Failed;
                    it.detail = "未生效 · 引导已重建".into();
                    it.error = Some("PE 修复箱引导项被第 4 步重建引导覆盖".into());
                    log("PE 修复箱未生效（引导已重建），清理本次 PE 文件与残留并记录");
                    cleanup_pe_rescue(tletter, log);
                }
            }
        }
        if let Some(p) = prog {
            if let Ok(mut g) = p.lock() {
                g.adv_items = adv_items.clone();
                g.rescue_effective = rescue_effective;
            }
        }
    }

    // 7. 清理 PE 临时引导项（失败只记录残留，不影响新 Windows 默认启动项）。
    set(3, 95.0, "清理 PE 引导项…");
    cleanup_boot(&task.bcd_guid, &task.ramdisk_guid, task.uefi, log);

    // 8. 预置进入系统后的 SYSTEM 收尾引导（与用户 F2 独立；零高级选项也写入）。
    // F2/F3 挂接失败时进入系统后不再登记对应任务（失败只记录本项）。
    task.hook_f2_registered = !adv_items
        .iter()
        .any(|i| i.id == "hook_f2" && i.is_failed());
    task.hook_f3_registered = !adv_items
        .iter()
        .any(|i| i.id == "hook_f3" && i.is_failed());
    let mut plan = crate::postboot::PostbootPlan::from_task(&task);
    plan.rescue_effective = rescue_effective;
    plan.has_advanced = has_any && !task.advanced_cancelled;
    let root = PathBuf::from(format!("{tletter}:\\"));
    let exe_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .or_else(|| {
            std::fs::read(format!(
                "{store}:\\Palingenesis\\palingenesis.exe"
            ))
            .ok()
        })
        .unwrap_or_default();
    match crate::postboot::stage_postboot_files(&root, &plan, &exe_bytes) {
        Ok(st) => {
            log(&format!(
                "SYSTEM 收尾引导已写入：postboot.exe / bootstrap.cmd / postboot-task.xml / state\\postboot.json（SetupComplete 标记块{}）",
                if st.marker_appended { "已追加" } else { "已存在" }
            ));
            if let Err(e) = crate::postboot::apply_program_data_acl(&root) {
                log(&format!("[!] 设置 ProgramData ACL 失败（将走管理员兜底重试）：{e}"));
                let _ = std::fs::write(
                    root.join("ProgramData")
                        .join("Palingenesis")
                        .join("bootstrap-failed.txt"),
                    crate::postboot::bootstrap_failed_content(&e),
                );
            }
        }
        Err(e) => {
            log(&format!("[!] 写入 SYSTEM 收尾引导失败（不改变重装结果，进入系统后走 UAC 兜底）：{e}"));
            let _ = std::fs::write(
                root.join("ProgramData")
                    .join("Palingenesis")
                    .join("bootstrap-failed.txt"),
                crate::postboot::bootstrap_failed_content(&e),
            );
        }
    }

    // 8.5 确保 unattend.xml 的 specialize 阶段以 SYSTEM 调 bootstrap.cmd：
    // 主入口不再依赖 SetupComplete.cmd（OEM key 非 Enterprise 会被 Windows 整段跳过），
    // 既覆盖无人值守直进桌面，也覆盖手动 OOBE 首次登录；SetupComplete 仅保留作兜底。
    match crate::options::ensure_postboot_unattend(&root, &task.target_arch, log) {
        Ok(true) => log("SYSTEM 收尾引导已挂到 unattend.xml specialize（开机/首次登录前即注册并触发 worker）"),
        Ok(false) => log("unattend.xml 已包含 SYSTEM 收尾引导入口"),
        Err(e) => log(&format!(
            "[!] 写入 unattend.xml 收尾入口失败（仍由 SetupComplete 兜底）：{e}"
        )),
    }

    // 9. 写部署报告（失败降级为仅日志，不影响重装结果与重启）。
    let report = build_deploy_report(&task, &adv_items, &plan, &task.bcd_guid);
    let report_target = root.join("Palingenesis").join("advanced-report.txt");
    let report_store = PathBuf::from(format!(
        "{store}:\\Palingenesis\\logs\\advanced-report-attempt-{}.txt",
        task.attempt
    ));
    for p in [report_target, report_store] {
        match (|| -> std::io::Result<()> {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(&p, report.as_bytes())
        })() {
            Ok(()) => log(&format!("部署报告已写入：{}", p.display())),
            Err(e) => log(&format!("[!] 报告写入失败（降级记录，不影响重启）：{}：{e}", p.display())),
        }
    }

    // 9.5 把存储分区的 PE 阶段日志与历史 attempt 报告脱敏后暂存到目标盘，供进入系统后
    // 日志整合一并归档（此步骤失败只记日志，不影响重装结果）。
    let store_logs = PathBuf::from(format!("{store}:\\Palingenesis\\logs"));
    match crate::log_archive::stage_pe_logs(&store_logs, &root, task.attempt, &stage_secrets) {
        Ok(files) => log(&format!(
            "PE 阶段日志/报告已脱敏暂存到目标盘 attempt {}（{} 个文件）",
            task.attempt,
            files.len()
        )),
        Err(e) => log(&format!(
            "[!] PE 阶段日志暂存失败（降级记录，不影响重装结果）：{e}"
        )),
    }

    set(4, 100.0, "部署完成，准备重启");
    Ok(())
}

fn build_deploy_report(
    task: &Task,
    items: &[crate::options::AdvItem],
    plan: &crate::postboot::PostbootPlan,
    bcd_guid: &str,
) -> String {
    let (y, mo, d, h, mi) = crate::now_local();
    let mut out = String::new();
    out.push_str(&format!(
        "[{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}] attempt {} · 重装结果: 成功\n",
        task.attempt
    ));
    out.push_str("核心步骤: 检查与格式化=完成; 应用映像=完成; 重建 Windows 引导=完成\n");
    out.push_str("高级选项（PE 内执行/写入）:\n");
    let pe: Vec<&crate::options::AdvItem> = items.iter().filter(|i| i.is_pe_item()).collect();
    if pe.is_empty() {
        out.push_str("(无需执行)\n");
    }
    for it in pe {
        out.push_str(&format!("{} {} {}\n", it.id, adv_status_label(it), adv_detail(it)));
    }
    out.push_str("进入系统后执行（不占 PE 进度、不阻塞重启）:\n");
    let post: Vec<&crate::options::AdvItem> =
        items.iter().filter(|i| !i.is_pe_item()).collect();
    if post.is_empty() {
        out.push_str("(无动态任务；基准收尾：日志整合回写 → 清理任务残留 → 更新最终报告 → 60 秒重启 → 自销毁)\n");
    }
    for it in post {
        out.push_str(&format!("{} {} {}\n", it.id, adv_status_label(it), adv_detail(it)));
    }
    let failed = items.iter().filter(|i| i.is_failed()).count();
    out.push_str(&format!("未生效合计: {failed} 项（仅高级选项/附加操作，不影响重装结果）\n"));
    out.push_str("结论: 重装成功，新系统可正常使用；未生效项不影响引导与重启\n");
    if !plan.is_zero_options() {
        out.push_str(&format!(
            "收尾计划: F2={} F3={} 自动登录清理={} PE自清理={} G9={} 融回D={} 护航={}\n",
            plan.hook_f2, plan.hook_f3, plan.unattended, plan.pe_rescue, plan.g9, plan.merge_d, plan.escort
        ));
    } else {
        out.push_str(&format!("{}\n", plan.zero_options_note()));
    }
    if !bcd_guid.is_empty() {
        out.push_str(&format!("PE 引导项: {bcd_guid}（已清理）\n"));
    }
    out
}

fn adv_status_label(it: &crate::options::AdvItem) -> &'static str {
    use crate::options::AdvStatus::*;
    match it.status {
        Pending | Running | Waiting => "等待",
        Done => "完成",
        Skipped => "跳过",
        Failed => "失败",
    }
}

fn adv_detail(it: &crate::options::AdvItem) -> String {
    if let Some(e) = &it.error {
        if it.is_failed() {
            return format!("{}（{e}）", it.detail);
        }
    }
    it.detail.clone()
}

/// 从 bcdedit 输出行中取第一个 `{...}` 标记（兼容中文标点/尾随句号）。
fn brace_token(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let rel = text[start..].find('}')?;
    Some(text[start..=start + rel].to_string())
}

/// 把 `bcdedit /enum all /v` 输出切成 (identifier, block) 列表。
fn bcd_blocks(out: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut cur_id: Option<String> = None;
    let mut cur_block = String::new();
    let flush = |id: &mut Option<String>, block: &mut String, blocks: &mut Vec<(String, String)>| {
        if let Some(i) = id.take() {
            if !block.is_empty() {
                blocks.push((i, std::mem::take(block)));
            }
        } else {
            block.clear();
        }
    };
    for line in out.lines() {
        let t = line.trim();
        let is_id = (t.starts_with("identifier") || t.starts_with("标识符")) && t.contains('{');
        if is_id {
            flush(&mut cur_id, &mut cur_block, &mut blocks);
            cur_id = brace_token(t);
            if cur_id.is_some() {
                cur_block.push_str(line);
                cur_block.push('\n');
            }
        } else if cur_id.is_some() {
            cur_block.push_str(line);
            cur_block.push('\n');
        }
    }
    flush(&mut cur_id, &mut cur_block, &mut blocks);
    blocks
}

/// 在 BCD 枚举结果中找 PE 修复箱 osloader 入口（精确匹配 description，排除 ramdisk 设备对象）。
fn rescue_osloader(out: &str) -> Option<(String, String)> {
    bcd_blocks(out).into_iter().find(|(_, block)| {
        block.lines().any(|l| {
            let t = l.trim();
            t.ends_with("Palingenesis PE Rescue")
        })
    })
}

/// 设置启动菜单：3 秒倒计时、把救援入口加入菜单并保持默认项为新 Windows。
/// bcdedit 在中文 / 英文系统上输出字段名和标点不同，GUID 统一用严格的 `{GUID}` 形状解析。
fn ensure_rescue_boot_menu(id: &str, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    run("bcdedit.exe", &["/timeout", "3"])
        .map_err(|e| format!("设置 3 秒倒计时失败：{e}"))?;
    let bm = run("bcdedit.exe", &["/enum", "{bootmgr}"]).unwrap_or_default();
    if !bm.contains(id) {
        let add = run(
            "bcdedit.exe",
            &["/set", "{bootmgr}", "displayorder", id, "/addlast"],
        )
        .or_else(|_| run("bcdedit.exe", &["/displayorder", id, "/addlast"]));
        match add {
            Ok(o) => {
                if !o.trim().is_empty() {
                    log(&o);
                }
            }
            Err(e) => return Err(format!("设置 3 秒倒计时与启动菜单顺序失败：{e}")),
        }
    }
    // 默认项不应是救援入口：若被设成救援入口，切回第一个非救援的 Windows winload 项。
    let default_id = bm
        .lines()
        .find(|l| {
            let t = l.trim();
            t.to_ascii_lowercase().starts_with("default") || t.starts_with("默认")
        })
        .and_then(brace_token);
    if default_id.as_deref() == Some(id) {
        let all = run("bcdedit.exe", &["/enum", "all", "/v"]).unwrap_or_default();
        let win_id = bcd_blocks(&all)
            .into_iter()
            .find(|(bid, block)| {
                bid != id
                    && !block.contains("Palingenesis PE Rescue ramdisk")
                    && block.contains("winload")
                    && !block.to_ascii_lowercase().contains("ramdisk")
            })
            .map(|(bid, _)| bid);
        if let Some(wid) = win_id {
            run("bcdedit.exe", &["/default", &wid])
                .map_err(|e| format!("设置 3 秒倒计时与默认新系统失败：{e}"))?;
            log(&format!("启动菜单默认项保持为新 Windows：{wid}"));
        } else {
            return Err(
                "设置 3 秒倒计时与默认新系统失败：默认启动项指向 PE 修复箱，且找不到可恢复的 Windows 引导项"
                    .into(),
            );
        }
    }
    log(&format!(
        "启动菜单已设置：3 秒倒计时，救援入口已加入启动菜单，默认项为新 Windows：{id}"
    ));
    Ok(())
}

fn rollback_rescue_entry(entry: &str, rd: &str, dst_dir: &str) {
    if !entry.is_empty() {
        let _ = run(
            "bcdedit.exe",
            &["/set", "{bootmgr}", "displayorder", entry, "/remove"],
        );
        let _ = run("bcdedit.exe", &["/delete", entry, "/f"]);
    }
    if !rd.is_empty() {
        let _ = run("bcdedit.exe", &["/delete", rd, "/f"]);
    }
    let _ = std::fs::remove_dir_all(dst_dir);
}

/// 安装 PE 修复箱（第 3 张卡 PE 内附加操作）：复制 PE 负载到目标盘并写入独立引导菜单项。
/// 该项可能被第 4 步 bcdboot 重建引导覆盖，最终以 [`verify_pe_rescue`] 为准。
pub(crate) fn install_pe_rescue(
    store: char,
    target: char,
    task: &Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    // 第 1 步：复制 PE 救援文件。
    let src_dir = format!("{store}:\\Palingenesis\\boot");
    let wim = format!("{src_dir}\\pe.wim");
    let sdi = format!("{src_dir}\\boot.sdi");
    if !Path::new(&wim).is_file() || !Path::new(&sdi).is_file() {
        return Err(format!("未找到 PE 修复箱负载（{wim} / {sdi}）"));
    }
    let dst_dir = format!("{target}:\\Palingenesis\\rescue");
    std::fs::create_dir_all(&dst_dir).map_err(|e| format!("创建 PE 修复箱目录失败：{e}"))?;
    log(&format!("复制 PE 救援文件：{wim} → {dst_dir}\\pe.wim"));
    let wim_bytes = std::fs::copy(&wim, format!("{dst_dir}\\pe.wim"))
        .map_err(|e| format!("复制 pe.wim 失败：{e}"))?;
    if wim_bytes == 0 {
        let _ = std::fs::remove_dir_all(&dst_dir);
        return Err("复制 pe.wim 失败：文件为空".into());
    }
    log(&format!("复制 PE 救援文件：{sdi} → {dst_dir}\\boot.sdi"));
    let sdi_bytes = std::fs::copy(&sdi, format!("{dst_dir}\\boot.sdi"))
        .map_err(|e| format!("复制 boot.sdi 失败：{e}"))?;
    if sdi_bytes == 0 {
        let _ = std::fs::remove_dir_all(&dst_dir);
        return Err("复制 boot.sdi 失败：文件为空".into());
    }

    // 第 2 步：创建私有 ramdisk 设备对象与独立救援 osloader 入口。
    let mut rd = String::new();
    let mut entry = String::new();
    let r = (|| -> Result<(), String> {
        rd = crate::peboot::new_guid().map_err(|e| format!("生成修复箱 ramdisk GUID 失败：{e}"))?;
        let out = run(
            "bcdedit.exe",
            &[
                "/create",
                &rd,
                "/d",
                "Palingenesis PE Rescue ramdisk",
                "/device",
            ],
        )
        .map_err(|e| format!("写入引导菜单项失败（创建 ramdisk 设备）：{e}"))?;
        log(&out);
        crate::peboot::set_sdi_device(&rd, target, log)
            .map_err(|e| format!("写入引导菜单项失败（ramdisksdidevice）：{e}"))?;
        run(
            "bcdedit.exe",
            &[
                "/set",
                &rd,
                "ramdisksdipath",
                "\\Palingenesis\\rescue\\boot.sdi",
            ],
        )
        .map_err(|e| format!("写入引导菜单项失败（ramdisksdipath）：{e}"))?;

        let out = run(
            "bcdedit.exe",
            &[
                "/create",
                "/d",
                "Palingenesis PE Rescue",
                "/application",
                "osloader",
            ],
        )
        .map_err(|e| format!("写入引导菜单项失败（创建救援入口）：{e}"))?;
        log(&out);
        entry = crate::peboot::find_guid(&out).ok_or_else(|| {
            format!(
                "写入引导菜单项失败：解析 bcdedit 输出的 GUID 失败（{}）",
                out.trim()
            )
        })?;
        log(&format!("PE 修复箱引导项 GUID：{entry}"));

        let loader = if task.uefi {
            "\\Windows\\System32\\boot\\winload.efi"
        } else {
            "\\Windows\\System32\\boot\\winload.exe"
        };
        let device = format!("ramdisk=[{target}:]\\Palingenesis\\rescue\\pe.wim,{rd}");
        for (k, v) in [
            ("device", device.as_str()),
            ("osdevice", device.as_str()),
            ("path", loader),
            ("systemroot", "\\Windows"),
            ("winpe", "Yes"),
            ("detecthal", "Yes"),
            ("ems", "No"),
            ("locale", "zh-CN"),
        ] {
            run("bcdedit.exe", &["/set", &entry, k, v]).map_err(|e| {
                format!("写入引导菜单项失败（设置 {k}）：{e}")
            })?;
        }
        log(&format!("PE 修复箱引导项已写入：{entry} → {device}"));
        Ok(())
    })();
    if let Err(e) = r {
        rollback_rescue_entry(&entry, &rd, &dst_dir);
        return Err(e);
    }

    // 第 3 步：3 秒倒计时、把救援入口加入启动菜单，并保持新 Windows 为默认。
    if let Err(e) = ensure_rescue_boot_menu(&entry, log) {
        rollback_rescue_entry(&entry, &rd, &dst_dir);
        return Err(e);
    }
    Ok(())
}

/// 最终校验 PE 修复箱引导项是否仍在（被 bcdboot 重建覆盖则返回 false）。
pub(crate) fn verify_pe_rescue(target: char, log: &mut dyn FnMut(&str)) -> bool {
    let dst = format!("{target}:\\Palingenesis\\rescue\\pe.wim");
    let sdi = format!("{target}:\\Palingenesis\\rescue\\boot.sdi");
    if !Path::new(&dst).is_file() || !Path::new(&sdi).is_file() {
        log("PE 修复箱文件不存在（校验失败）");
        return false;
    }
    match run("bcdedit.exe", &["/enum", "all", "/v"]) {
        Ok(out) => {
            let Some((id, block)) = rescue_osloader(&out) else {
                log("BCD 中找不到 PE 修复箱入口（可能已被重建引导覆盖）");
                return false;
            };
            if !block
                .to_ascii_lowercase()
                .contains("\\palingenesis\\rescue\\pe.wim")
            {
                log("PE 修复箱入口的设备路径不是 \\Palingenesis\\rescue\\pe.wim（校验失败）");
                return false;
            }
            // bcdboot 重建后可能重置 timeout / displayorder，最终以这里的回读和补齐为准。
            if let Err(e) = ensure_rescue_boot_menu(&id, log) {
                log(&format!("校验 PE 修复箱启动菜单失败：{e}"));
                return false;
            }
            log(&format!(
                "PE 修复箱引导项校验通过：{id} → \\Palingenesis\\rescue\\pe.wim"
            ));
            true
        }
        Err(e) => {
            log(&format!("校验 PE 修复箱引导项失败：{e}"));
            false
        }
    }
}

/// 清理本次 PE 修复箱复制的文件与引导菜单项（失败只记录残留，不影响新 Windows 默认项）。
pub(crate) fn cleanup_pe_rescue(target: char, log: &mut dyn FnMut(&str)) {
    let dir = format!("{target}:\\Palingenesis\\rescue");
    if let Ok(out) = run("bcdedit.exe", &["/enum", "all", "/v"]) {
        let blocks = bcd_blocks(&out);
        let mut entries: Vec<String> = Vec::new();
        let mut devices: Vec<String> = Vec::new();
        for (id, block) in blocks {
            let is_entry = block.lines().any(|l| {
                let t = l.trim();
                t.ends_with("Palingenesis PE Rescue")
            });
            let is_rd = block.lines().any(|l| {
                let t = l.trim();
                t.ends_with("Palingenesis PE Rescue ramdisk")
            });
            if is_entry {
                entries.push(id);
            } else if is_rd {
                devices.push(id);
            }
        }
        // 先删 osloader 入口，再删不再被引用的私有 ramdisk 设备对象。
        for id in entries.into_iter().chain(devices) {
            let _ = run(
                "bcdedit.exe",
                &["/set", "{bootmgr}", "displayorder", &id, "/remove"],
            );
            if let Err(e) = run("bcdedit.exe", &["/delete", &id, "/f"]) {
                log(&format!("[!] 删除 PE 修复箱引导项 {id} 失败：{e}"));
            } else {
                log(&format!("已删除 PE 修复箱引导项 {id}"));
            }
        }
    }
    if Path::new(&dir).exists() {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => log("已清理 PE 修复箱文件"),
            Err(e) => log(&format!("[!] 清理 PE 修复箱文件失败（残留已记录）：{e}")),
        }
    }
}

fn diag(store: char, task: &Task, log: &mut dyn FnMut(&str)) {
    log("诊断模式：只记录，不写盘");
    let snap = crate::hw::probe();
    let mut text = format!(
        "pe diagnostic\nsystem_drive={:?}\nstorage={store}:\n",
        std::env::var("SystemDrive")
    );
    for d in &snap.disks {
        text.push_str(&format!(
            "disk {} model={:?} size={} style={:?} parts={}\n",
            d.index,
            d.model,
            d.size,
            d.style,
            d.parts.len()
        ));
        for p in &d.parts {
            text.push_str(&format!(
                "  off={} size={} kind={:?} letter={:?}\n",
                p.offset, p.size, p.kind, p.letter
            ));
        }
    }
    text.push_str(&format!(
        "task target: disk={} part={} sig={:#x} model={:?}\n",
        task.target_disk, task.target_part, task.disk_sig, task.disk_model
    ));
    match crate::hw::disk_signature(task.target_disk) {
        Some(sig) => text.push_str(&format!(
            "live signature = {sig:#x} → {}\n",
            if sig == task.disk_sig {
                "匹配"
            } else {
                "不匹配！"
            }
        )),
        None => text.push_str("live signature = 读不到\n"),
    }
    let path = format!("{store}:\\Palingenesis\\pe-ok.txt");
    let _ = std::fs::write(&path, &text);
    log(&text);
    log(&format!("已写 {path}"));
}

fn drivers_payload_dir(store: char) -> Option<PathBuf> {
    let staged = PathBuf::from(format!("{store}:\\Palingenesis\\drivers"));
    if staged.join("manifest.json").is_file() {
        return Some(staged);
    }
    crate::bundled_drivers_dir()
}

/// F5 当前目标系统对应的用户驱动来源：默认目录按目标系统进入子目录；
/// 若填写了自定义文件夹，则默认目录和自定义文件夹都会读取（两者同时生效）。
fn user_driver_sources(task: &Task) -> Vec<(crate::drivers::TargetOs, &'static str, PathBuf)> {
    let os = crate::drivers::TargetOs::from_version(task.target_os_major, task.target_os_build);
    if os == crate::drivers::TargetOs::Unknown {
        return Vec::new();
    }
    let mut out = Vec::new();
    let default_dir =
        crate::drivers::user_driver_dir(&crate::drivers::default_user_driver_root(), os);
    if crate::drivers::has_inf(&default_dir) {
        out.push((os, "默认目录", default_dir.clone()));
    }
    let custom = task.custom_driver_dir.trim();
    if !custom.is_empty() {
        let custom_dir = PathBuf::from(custom);
        if custom_dir != default_dir && crate::drivers::has_inf(&custom_dir) {
            out.push((os, "自定义目录", custom_dir));
        }
    }
    out
}

/// 把默认目录和自定义目录里的用户驱动分别暂存到 payload 下。
fn stage_custom_drivers(store: char, task: &Task, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let base = PathBuf::from(format!("{store}:\\Palingenesis\\payload\\drivers-custom"));
    if base.exists() {
        let _ = std::fs::remove_dir_all(&base);
    }
    // 先复制默认目录，再复制自定义目录到同一目录：相对路径相同的文件由自定义目录覆盖。
    for (os, label, src) in user_driver_sources(task) {
        log(&format!(
            "暂存 F5 用户驱动（{} · {}）：{} → {}",
            os.label(),
            label,
            src.display(),
            base.display()
        ));
        copy_dir_all(&src, &base, log)?;
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    copy_dir_all_filtered(src, dst, &[], log)
}

/// 复制目录树；`skip_top` 为只在源根目录跳过的子目录名（忽略大小写）。
fn copy_dir_all_filtered(
    src: &Path,
    dst: &Path,
    skip_top: &[&str],
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建 {} 失败：{e}", dst.display()))?;
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((s, d)) = stack.pop() {
        let at_root = s == src;
        let rd = std::fs::read_dir(&s).map_err(|e| format!("读取 {} 失败：{e}", s.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            let sp = ent.path();
            let dp = d.join(ent.file_name());
            let meta = std::fs::symlink_metadata(&sp).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!("驱动目录不允许符号链接：{}", sp.display()));
            }
            if meta.is_dir() {
                let name = ent.file_name().to_string_lossy().to_string();
                if at_root && skip_top.iter().any(|x| name.eq_ignore_ascii_case(x)) {
                    continue;
                }
                std::fs::create_dir_all(&dp).map_err(|e| e.to_string())?;
                stack.push((sp, dp));
            } else if meta.is_file() {
                std::fs::copy(&sp, &dp).map_err(|e| format!("复制 {} 失败：{e}", sp.display()))?;
                count += 1;
                bytes += meta.len();
            }
        }
    }
    log(&format!(
        "复制目录 {} → {}（{} 个文件，{:.1} MB）",
        src.display(),
        dst.display(),
        count,
        bytes as f64 / (1024.0 * 1024.0)
    ));
    Ok(())
}

fn run_dism(args: &[String], store: char, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let logs = format!("{store}:\\Palingenesis\\logs");
    let _ = std::fs::create_dir_all(&logs);
    let mut full = args.to_vec();
    full.push(format!("/LogPath:{logs}\\dism-driver.log"));
    full.push("/LogLevel:3".into());
    let refs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
    let out = run("dism.exe", &refs)?;
    log(&out);
    Ok(())
}

/// P1-15：需要按当前硬件匹配驱动时，枚举失败必须向上返回错误；只有不需要枚举时
/// （无匹配需求 / 已手动强制）才允许得到空列表。
fn resolve_driver_hardware_ids<F>(needed: bool, enumerate: F) -> Result<Vec<String>, String>
where
    F: FnOnce() -> Result<Vec<String>, String>,
{
    if !needed {
        return Ok(Vec::new());
    }
    enumerate().map_err(|e| {
        format!("枚举当前硬件 ID 失败，无法判断该注入哪些驱动（已中止，不按「无驱动」继续）：{e}")
    })
}

/// 映像应用完成后：Win7 NVMe/USB3 离线注入、目标系统存储控制器驱动、F5 用户自备驱动。
pub(crate) fn apply_offline_drivers(
    store: char,
    target: char,
    task: &Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let Some(dir) = drivers_payload_dir(store) else {
        log("未找到随包 Drivers 目录，跳过离线驱动注入");
        return Ok(());
    };
    let verified =
        crate::drivers::verify_dir(&dir).map_err(|e| format!("随包驱动目录校验失败：{e}"))?;
    let image = format!("{target}:\\");
    let target_os =
        crate::drivers::TargetOs::from_version(task.target_os_major, task.target_os_build);
    let win7 = target_os == crate::drivers::TargetOs::Win7;
    let win7_x64 = win7 && task.target_arch.eq_ignore_ascii_case("amd64");
    // P1-15：只有确实需要按当前硬件 ID 自动匹配时才枚举；枚举失败必须中止，
    // 绝不能把失败当成空列表、静默按「无驱动」继续。
    // 手动强制注入（force_usb3_all / force_storage_controller）不依赖硬件 ID。
    let need_hw_ids = (win7_x64 && !task.install.force_usb3_all)
        || (task.target_os_major >= 10 && !task.install.force_storage_controller);
    let hw_ids = resolve_driver_hardware_ids(need_hw_ids, crate::drivers::present_hardware_ids)?;
    if !need_hw_ids {
        log("当前驱动注入不依赖硬件 ID（无需匹配或已手动指定），跳过硬件枚举");
    }
    let win7_dir = crate::drivers::builtin_os_dir(&dir, crate::drivers::TargetOs::Win7)
        .ok_or_else(|| "无法定位随包 Win7 驱动目录".to_string())?;
    let storage_base = crate::drivers::storage_controller_base(&dir, target_os);

    // G3：Win7 x64 + 原生 NVMe（或手动强制）-> 按顺序安装两个微软补丁 CAB。
    let force_nvme = task.install.force_nvme;
    if win7_x64
        && (crate::hw::disk_bus(task.target_disk) == Some(crate::hw::BusKind::Nvme) || force_nvme)
    {
        let cabs = crate::drivers::nvme_cab_paths(&verified.manifest, &dir)?;
        log(&format!(
            "Win7 x64：{}，安装 {} 个补丁 CAB",
            if force_nvme {
                "手动强制 NVMe 补丁"
            } else {
                "原生 NVMe 目标盘"
            },
            cabs.len()
        ));
        for cab in cabs {
            log(&format!("DISM Add-Package {}", cab.display()));
            let args = vec![
                format!("/Image:{image}"),
                "/Add-Package".into(),
                format!("/PackagePath:{}", cab.display()),
            ];
            run_dism(&args, store, log)?;
        }
        let sys = format!("{target}:\\Windows\\System32\\drivers\\stornvme.sys");
        let port = format!("{target}:\\Windows\\System32\\drivers\\storport.sys");
        if !Path::new(&sys).is_file() {
            return Err(format!("NVMe 补丁安装后缺少 {sys}"));
        }
        let v = crate::drivers::file_version(Path::new(&sys))
            .ok_or_else(|| format!("读不到 {sys} 的文件版本"))?;
        if v.0 != 6 || v.1 != 1 || v.2 != 7601 {
            return Err(format!(
                "stornvme.sys 版本异常：{}.{}.{}.{}",
                v.0, v.1, v.2, v.3
            ));
        }
        log(&format!(
            "stornvme.sys 版本 {}.{}.{}.{}，storport.sys 存在={}",
            v.0,
            v.1,
            v.2,
            v.3,
            Path::new(&port).is_file()
        ));
    } else if win7_x64 {
        log("目标盘不是原生 NVMe 总线，跳过 Win7 NVMe 补丁");
    }

    // G4：Win7 x64 自动匹配只注入匹配包；手动强制时一次注入全部 13 个随包厂商包。
    if win7_x64 {
        if task.install.force_usb3_all {
            log("Win7 USB3：手动指定，注入全部 13 个随包 USB3 驱动包");
            let mut ok_count = 0usize;
            let mut err_count = 0usize;
            for pkg in &verified.manifest.win7.usb3 {
                let pkg_dir = win7_dir.join("usb3").join(&pkg.directory);
                log(&format!("Win7 USB3：强制注入 {}", pkg.directory));
                let args = vec![
                    format!("/Image:{image}"),
                    "/Add-Driver".into(),
                    format!("/Driver:{}", pkg_dir.display()),
                    "/Recurse".into(),
                ];
                match run_dism(&args, store, log) {
                    Ok(()) => ok_count += 1,
                    Err(e) => {
                        err_count += 1;
                        log(&format!(
                            "Win7 USB3：{} 注入失败（继续其他包）：{e}",
                            pkg.directory
                        ));
                    }
                }
            }
            if ok_count == 0 {
                return Err("全部 USB3 驱动包注入均失败".into());
            }
            log(&format!(
                "Win7 USB3 全部注入完成：成功 {ok_count} 个，失败 {err_count} 个"
            ));
        } else if !hw_ids.is_empty() {
            let selected = crate::drivers::select_usb3_packages(
                &verified.manifest,
                &dir,
                &hw_ids,
                &task.target_arch,
            )?;
            if selected.is_empty() {
                log("Win7 USB3：当前硬件未匹配到随包 WHQL 驱动包");
            } else {
                for (pkg, pkg_dir) in selected {
                    log(&format!(
                        "Win7 USB3：匹配包 {}，DISM Add-Driver {}",
                        pkg.directory,
                        pkg_dir.display()
                    ));
                    let args = vec![
                        format!("/Image:{image}"),
                        "/Add-Driver".into(),
                        format!("/Driver:{}", pkg_dir.display()),
                        "/Recurse".into(),
                    ];
                    run_dism(&args, store, log)?;
                }
            }
        }
    }

    // G5：目标系统为 Win10/11 时，把匹配到的存储控制器驱动也加入离线系统 DriverStore。
    if task.target_os_major >= 10 {
        let selected: Vec<&crate::drivers::StoragePackage> =
            if task.install.force_storage_controller {
                log("目标系统离线注入：手动指定，依次尝试两个 Intel VMD 驱动包");
                verified.manifest.storage_controller.iter().collect()
            } else if !hw_ids.is_empty() {
                crate::drivers::select_storage_packages(&verified.manifest, &hw_ids)?
            } else {
                Vec::new()
            };
        for pkg in selected {
            let pkg_dir = storage_base.join(&pkg.name);
            log(&format!(
                "目标系统离线注入存储控制器驱动：{} {}",
                pkg.name, pkg.version
            ));
            let args = vec![
                format!("/Image:{image}"),
                "/Add-Driver".into(),
                format!("/Driver:{}", pkg_dir.display()),
                "/Recurse".into(),
            ];
            if task.install.force_storage_controller {
                match run_dism(&args, store, log) {
                    Ok(()) => {}
                    Err(e) => log(&format!(
                        "离线注入 {} 失败（继续尝试另一个包）：{e}",
                        pkg.name
                    )),
                }
            } else {
                run_dism(&args, store, log)?;
            }
        }
    }

    // F5：目标系统对应的用户驱动目录暂存到 payload 后有 .inf 时递归注入。
    let custom = PathBuf::from(format!("{store}:\\Palingenesis\\payload\\drivers-custom"));
    if crate::drivers::has_inf(&custom) {
        log(&format!(
            "F5 用户自备驱动（{}）：DISM Add-Driver {}",
            target_os.label(),
            custom.display()
        ));
        let mut args = vec![
            format!("/Image:{image}"),
            "/Add-Driver".into(),
            format!("/Driver:{}", custom.display()),
            "/Recurse".into(),
        ];
        if win7 {
            args.push("/ForceUnsigned".into());
        }
        run_dism(&args, store, log)?;
    }
    Ok(())
}

/// 桌面侧：把 PE 运行环境（wim/sdi/exe/运行库/随包驱动）写到存储分区，并写任务文件。
/// store：镜像 / 驱动 / 任务存储分区（保持原选盘规则）。
/// boot_store：只放 PE 引导负载（pe.wim / boot.sdi）的盘，当前 Windows 同盘（优先 C:）。
#[allow(clippy::too_many_arguments)]
/// 全盘清理软件护航：把完整软件主体暂存到存储分区负载目录。
/// 供桌面准备阶段（目标盘格式化前）和 WinPE 直接部署阶段（PE 盘符/内存盘重启后消失前）共用。
/// 已有匹配 attempt/source 的暂存副本时直接沿用，避免 PE 内盘符变化导致重复复制失败。
pub fn stage_escort_source(
    store: char,
    task: &Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if !task.install.full_disk_wipe {
        return Ok(());
    }
    let root = format!("{store}:\\Palingenesis");
    let payload = Path::new(&root).join("payload");
    let stage_dir = payload.join("escort-source");
    let marker = payload.join("escort-stage.txt");
    let source = task.install.escort_source_dir.trim();
    let attempt = task.attempt.max(1);
    let marker_text = std::fs::read_to_string(&marker).ok();
    let reuse = marker_text.is_some_and(|text| {
        let a = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("attempt="))
            .and_then(|v| v.trim().parse::<u32>().ok());
        let s = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("source="))
            .map(|v| v.trim());
        a == Some(attempt) && s == Some(source) && stage_dir.is_dir()
    });
    if reuse {
        log(&format!(
            "全盘清理软件护航：沿用已暂存的软件主体 {}",
            stage_dir.display()
        ));
        return Ok(());
    }
    if source.is_empty() {
        return Err("全盘清理软件护航：未配置软件主体目录".into());
    }
    let src = PathBuf::from(source);
    if !src.is_dir() {
        return Err(format!(
            "全盘清理软件护航：未找到软件主体目录 {}",
            src.display()
        ));
    }
    std::fs::create_dir_all(&payload).map_err(|e| format!("创建护航暂存目录失败：{e}"))?;
    if stage_dir.exists() {
        std::fs::remove_dir_all(&stage_dir)
            .map_err(|e| format!("清理旧护航暂存目录失败：{e}"))?;
    }
    copy_dir_all_filtered(&src, &stage_dir, &["ISO", "PE"], log)?;
    std::fs::write(&marker, format!("attempt={attempt}\nsource={source}\n"))
        .map_err(|e| format!("写入护航暂存标记失败：{e}"))?;
    log(&format!(
        "全盘清理软件护航：软件主体已暂存到 {}（跳过软件目录内的 ISO/PE 镜像目录；防目标盘格式化/PE 重启后源目录丢失）",
        stage_dir.display()
    ));
    Ok(())
}

pub fn stage_payload(
    work_pe_wim: &str,
    work_boot_sdi: &str,
    exe_src: &str,
    store: char,
    boot_store: char,
    task: &mut Task,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let root = format!("{store}:\\Palingenesis");
    // 引导负载与任务/镜像/驱动分盘：bootmgr 预启动阶段直接从当前 Windows 同盘读 ramdisk。
    let boot = format!("{boot_store}:\\Palingenesis\\boot");
    std::fs::create_dir_all(&boot).map_err(|e| e.to_string())?;
    copy_file(work_pe_wim, &format!("{boot}\\pe.wim"), log)?;
    copy_file(work_boot_sdi, &format!("{boot}\\boot.sdi"), log)?;
    // 桌面模式：PE 修复箱在 PE 内从 store:\Palingenesis\boot 取源负载；
    // 若 boot_store 与 store 不同（常见：boot_store=C: 目标盘会被格式化，store=D: 存储区），
    // 必须把 PE 负载额外保留在持久存储分区一份，否则修复箱找不到 pe.wim/boot.sdi。
    if store != boot_store {
        let store_boot = format!("{store}:\\Palingenesis\\boot");
        std::fs::create_dir_all(&store_boot).map_err(|e| e.to_string())?;
        copy_file(work_pe_wim, &format!("{store_boot}\\pe.wim"), log)?;
        copy_file(work_boot_sdi, &format!("{store_boot}\\boot.sdi"), log)?;
    }
    copy_file(exe_src, &format!("{root}\\palingenesis.exe"), log)?;
    if let Some(dir) = Path::new(exe_src).parent() {
        for name in ["libwim-15.dll", "wimlib-imagex.exe"] {
            let src = crate::sibling_file(name).unwrap_or_else(|| dir.join(name));
            if src.is_file() {
                copy_file(&src.display().to_string(), &format!("{root}\\{name}"), log)?;
            }
        }
    }
    // 随包驱动整包复制到存储分区，PE 内按同一份 manifest 校验后再使用。
    if let Some(src) = crate::bundled_drivers_dir() {
        let dst = Path::new(&root).join("drivers");
        copy_dir_all(&src, &dst, log)?;
    }
    // F5 用户驱动目录：默认目录按目标系统进入 Win7/Win10/Win11 子目录；
    // 若选了自定义文件夹，则两者一起暂存，安装时都会注入。
    stage_custom_drivers(store, task, log)?;
    task.custom_drivers_staged = true;
    // 高级选项文件在桌面准备阶段就暂存到存储分区并改写为相对 payload 路径，
    // 避免重启进 PE 后盘符变化导致原路径失效。
    crate::options::stage_assets(store, task, log)?;
    // 全盘清理软件护航：目标盘会被格式化，原软件目录若在目标盘/旧系统盘或后续盘符变化都会失效。
    // 在桌面准备阶段就把完整软件主体（exe / Tools / Licenses / 配置）暂存到存储分区负载目录，
    // 进入新系统后由收尾器优先读原目录、原目录不存在则读这份暂存副本。
    stage_escort_source(store, task, log)?;
    std::fs::create_dir_all(format!("{root}\\logs")).map_err(|e| e.to_string())?;
    write_task(&format!("{root}\\task.json"), task)?;
    log(&format!("任务文件：{root}\\task.json"));
    Ok(())
}

/// 桌面侧：把镜像复制到存储分区（镜像原本在目标分区或别的盘时）。
pub fn copy_image_to_store(
    src: &str,
    store: char,
    rel: &str,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let dst = format!("{store}:{rel}");
    copy_file(src, &dst, log)
}

fn copy_file(src: &str, dst: &str, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    if let Some(d) = Path::new(dst).parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::copy(src, dst).map_err(|e| format!("复制到 {dst} 失败：{e}"))?;
    let mb = std::fs::metadata(dst)
        .map(|m| m.len() / (1024 * 1024))
        .unwrap_or(0);
    log(&format!("{dst}  {mb} MB"));
    Ok(())
}

/// 桌面侧：清理已安装的 PE 负载（保留日志）。
pub fn remove_payload(store: char, log: &mut dyn FnMut(&str)) {
    let root = format!("{store}:\\Palingenesis");
    for rel in [
        "boot",
        "palingenesis.exe",
        "libwim-15.dll",
        "wimlib-imagex.exe",
        "task.json",
        "drivers",
        "payload",
    ] {
        let p = PathBuf::from(&root).join(rel);
        let r = if p.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        if r.is_ok() {
            log(&format!("已删除 {}", p.display()));
        }
    }
}

/// 桌面侧：只清理 PE 引导负载（pe.wim / boot.sdi），不动同一目录下的任务、镜像、驱动与日志。
/// 用于 PE 引导负载与任务存储分区不同的场景（引导负载在当前 Windows 盘、任务在存储分区）。
pub fn remove_boot_payload(store: char, log: &mut dyn FnMut(&str)) {
    let boot = PathBuf::from(format!("{store}:\\Palingenesis\\boot"));
    for name in ["pe.wim", "boot.sdi"] {
        let p = boot.join(name);
        match std::fs::remove_file(&p) {
            Ok(()) => log(&format!("已删除 {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log(&format!("[!] 删除 {} 失败：{e}", p.display())),
        }
    }
    match std::fs::remove_dir(&boot) {
        Ok(()) => log(&format!("已删除空目录 {}", boot.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log(&format!("[!] 引导目录未删除（可能仍有其它文件）：{e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_success_sets_60s_restart_countdown() {
        let prog = std::sync::Arc::new(std::sync::Mutex::new(PeProgress::default()));
        assert!(
            finish_direct_success(&prog, true),
            "reboot_after 应开启 60 秒自动重启倒计时"
        );
        {
            let g = prog.lock().unwrap();
            assert!(g.done);
            assert_eq!(g.phase, 3);
            assert_eq!(g.pct, 100.0);
            let left = g
                .reboot_secs_left()
                .expect("完成后必须有 60 秒倒计时截止时刻");
            assert!((59..=60).contains(&left), "left={left}");
            assert!(g.msg.contains("60 秒后自动重启"));
        }
        let prog = std::sync::Arc::new(std::sync::Mutex::new(PeProgress::default()));
        assert!(!finish_direct_success(&prog, false));
        assert!(prog.lock().unwrap().reboot_at.is_none());
    }

    #[test]
    fn parses_wimlib_percent() {
        assert_eq!(parse_pct("Extracting file data: 37% done"), Some(37.0));
        assert_eq!(parse_pct("1.2 GiB written, 740 MiB/s"), None);
        assert_eq!(parse_pct("no percent"), None);
    }

    fn valid_task_for_test() -> Task {
        Task {
            mode: "deploy".into(),
            created: "2026-12-18 21:00".into(),
            target_disk: 1,
            target_part: 3,
            target_offset: 1024,
            target_size: 4096,
            target_vol: "C:".into(),
            disk_sig: 0xDEAD_BEEF,
            uefi: false,
            image_rel: "\\ISO\\a.iso".into(),
            image_kind: "iso".into(),
            image_index: 1,
            storage_vol: "D:".into(),
            boot_vol: "C:".into(),
            format_partition: true,
            add_boot: true,
            reboot_after: true,
            ..Default::default()
        }
    }

    #[test]
    fn task_roundtrip_and_safe_defaults() {
        let dir = std::env::temp_dir().join("pal-task-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("task.json");
        let t = valid_task_for_test();
        write_task(p.to_string_lossy().as_ref(), &t).unwrap();
        let back = read_task(p.to_string_lossy().as_ref()).unwrap();
        assert_eq!(back.target_disk, 1);
        assert_eq!(back.disk_sig, 0xDEAD_BEEF);
        assert_eq!(back.image_parts, Vec::<String>::new());
        assert_eq!(back.boot_vol, "C:");
        assert_eq!(back.storage_vol, "D:");
        let _ = std::fs::remove_file(&p);

        // 安全默认值：不能因为缺字段而默认格式化/重启。
        let d = Task::default();
        assert!(!d.format_partition);
        assert!(!d.add_boot);
        assert!(!d.reboot_after);
    }

    #[test]
    fn task_rejects_missing_or_invalid_critical_fields() {
        let dir = std::env::temp_dir().join("pal-task-invalid-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("task.json");
        let t = valid_task_for_test();
        let full = serde_json::to_value(&t).unwrap();
        for key in [
            "mode",
            "format_partition",
            "reboot_after",
            "target_size",
            "image_kind",
        ] {
            let mut v = full.clone();
            v.as_object_mut().unwrap().remove(key);
            std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
            let e = read_task(p.to_string_lossy().as_ref()).unwrap_err();
            assert!(e.contains(key), "缺 {key} 的错误不够明确：{e}");
        }
        let mut bad = full.clone();
        bad["image_kind"] = serde_json::json!("raw");
        std::fs::write(&p, serde_json::to_string(&bad).unwrap()).unwrap();
        assert!(read_task(p.to_string_lossy().as_ref()).is_err());
        let mut empty = full.clone();
        empty.as_object_mut().unwrap().remove("image_rel");
        std::fs::write(&p, serde_json::to_string(&empty).unwrap()).unwrap();
        assert!(read_task(p.to_string_lossy().as_ref()).is_err());
        // 旧任务没有这个字段：按桌面已暂存处理，避免 PE 内再次删用户驱动目录。
        let mut legacy = full.clone();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("custom_drivers_staged");
        std::fs::write(&p, serde_json::to_string(&legacy).unwrap()).unwrap();
        let old = read_task(p.to_string_lossy().as_ref()).unwrap();
        assert!(old.custom_drivers_staged);
        let _ = std::fs::remove_file(&p);
    }

    fn bl_part(
        letter: Option<char>,
        offset: u64,
        size: u64,
        number: u32,
        bitlocker: Option<bool>,
        locked: bool,
    ) -> crate::hw::PartInfo {
        crate::hw::PartInfo {
            offset,
            size,
            number,
            kind: crate::hw::PartKind::Data,
            primary: true,
            active: false,
            letter,
            label: Some("test".into()),
            fs: Some("NTFS".into()),
            free: Some(1024),
            total: Some(size),
            bitlocker,
            locked,
            current: false,
            foreign: false,
            has_windows: false,
        }
    }

    fn bl_disks(
        target_bl: Option<bool>,
        target_locked: bool,
        store_bl: Option<bool>,
        store_locked: bool,
    ) -> Vec<crate::hw::DiskInfo> {
        vec![
            crate::hw::DiskInfo {
                index: 0,
                style: crate::hw::PartStyle::Gpt,
                parts: vec![bl_part(Some('D'), 0, 4096, 1, store_bl, store_locked)],
                ..Default::default()
            },
            crate::hw::DiskInfo {
                index: 1,
                style: crate::hw::PartStyle::Gpt,
                parts: vec![
                    crate::hw::PartInfo {
                        kind: crate::hw::PartKind::Esp,
                        offset: 0,
                        size: 100,
                        number: 1,
                        fs: Some("FAT32".into()),
                        bitlocker: Some(false),
                        ..Default::default()
                    },
                    bl_part(Some('C'), 1024, 4096, 3, target_bl, target_locked),
                ],
                ..Default::default()
            },
        ]
    }

    #[test]
    fn deploy_bitlocker_check_passes_only_when_explicitly_unencrypted() {
        let t = valid_task_for_test();
        let r = evaluate_deploy_bitlocker(&bl_disks(Some(false), false, Some(false), false), &t, 'D');
        assert!(r.passed(), "{:?}", r.error);
        assert!(r.logs.iter().any(|l| l.contains("检查通过")));
        assert!(r.logs.iter().any(|l| l.contains("C:") && l.contains("未加密")));
        assert!(r.logs.iter().any(|l| l.contains("D:") && l.contains("未加密")));
    }

    #[test]
    fn deploy_bitlocker_check_blocks_accessible_but_encrypted_target() {
        let t = valid_task_for_test();
        let r = evaluate_deploy_bitlocker(&bl_disks(Some(true), false, Some(false), false), &t, 'D');
        assert!(!r.passed());
        let e = r.error.unwrap();
        assert!(e.contains("先检查后格式化"), "{e}");
        assert!(e.contains("BitLocker 检查未通过"), "{e}");
        assert!(e.contains("仍处于加密状态"), "{e}");
        assert!(e.contains("未格式化 C:"), "{e}");
        assert!(e.contains("未写入映像"), "{e}");
        assert!(e.contains("未修改引导"), "{e}");
        assert!(e.contains("可安全重启回到原系统"), "{e}");
        assert!(r.logs.iter().any(|l| l.contains("规则：先检查、后格式化")));
        assert!(r.logs.iter().any(|l| l.contains("BitLocker 检查未通过")));
    }

    #[test]
    fn deploy_bitlocker_check_blocks_unknown_locked_and_dependency_disk() {
        let t = valid_task_for_test();
        // 状态未知（bitlocker=None）必须 fail-closed。
        let unknown =
            evaluate_deploy_bitlocker(&bl_disks(Some(false), false, None, false), &t, 'D');
        let e = unknown.error.expect("状态未知必须阻止");
        assert!(e.contains("状态未知") && e.contains("不能猜测"), "{e}");
        assert!(e.contains("未格式化 C:") && e.contains("可安全重启回到原系统"), "{e}");

        // 锁定。
        let locked =
            evaluate_deploy_bitlocker(&bl_disks(Some(false), false, Some(true), true), &t, 'D');
        let e = locked.error.expect("锁定必须阻止");
        assert!(e.contains("锁定状态"), "{e}");

        // 同盘其他依赖分区（如存储盘上的 G:）仍加密/未知也必须阻止。
        let mut disks = bl_disks(Some(false), false, Some(false), false);
        disks[0].parts.push(bl_part(Some('G'), 4096, 4096, 2, Some(true), false));
        let dep = evaluate_deploy_bitlocker(&disks, &t, 'D');
        let e = dep.error.expect("依赖盘上的加密分区必须阻止");
        assert!(e.contains("G:") && e.contains("加密"), "{e}");

        // 即使关闭格式化选项，安全检查也不可跳过。
        let mut nofmt = valid_task_for_test();
        nofmt.format_partition = false;
        let r = evaluate_deploy_bitlocker(&bl_disks(Some(true), false, Some(false), false), &nofmt, 'D');
        assert!(!r.passed(), "format_partition=false 也不能跳过 BitLocker 检查");
    }

    #[test]
    fn deploy_bitlocker_check_fails_closed_when_store_or_target_identity_unknown() {
        let t = valid_task_for_test();
        // 存储卷盘符在布局中找不到 → 无法确认，不能当作未加密。
        let r = evaluate_deploy_bitlocker(&bl_disks(Some(false), false, Some(false), false), &t, 'Z');
        let e = r.error.expect("找不到存储卷必须阻止");
        assert!(e.contains("无法确认存储卷 Z:"), "{e}");
        // 目标分区身份对不上 → 同样阻止。
        let mut disks = bl_disks(Some(false), false, Some(false), false);
        disks[1].parts[1].offset = 2048;
        let r = evaluate_deploy_bitlocker(&disks, &t, 'D');
        let e = r.error.expect("目标身份不匹配必须阻止");
        assert!(e.contains("目标分区身份不匹配"), "{e}");
    }

    #[test]
    fn deploy_bitlocker_check_rejects_ambiguous_store_and_store_on_target() {
        let t = valid_task_for_test();
        // 存储盘符同时出现在两个分区 → 身份不唯一，必须阻止。
        let mut disks = bl_disks(Some(false), false, Some(false), false);
        disks[1].parts.push(bl_part(Some('D'), 8192, 4096, 4, Some(false), false));
        let r = evaluate_deploy_bitlocker(&disks, &t, 'D');
        let e = r.error.expect("重复存储盘符必须阻止");
        assert!(e.contains("多个分区") || e.contains("身份不唯一"), "{e}");

        // 存储分区 == 目标分区（镜像位于将被格式化的分区）→ 阻止。
        let mut t2 = valid_task_for_test();
        t2.target_disk = 0;
        t2.target_offset = 0;
        t2.target_size = 4096;
        t2.target_part = 1;
        t2.target_vol = "D:".into();
        let r = evaluate_deploy_bitlocker(&bl_disks(Some(false), false, Some(false), false), &t2, 'D');
        let e = r.error.expect("存储与目标同分区必须阻止");
        assert!(e.contains("同一个分区"), "{e}");
    }

    #[test]
    fn deploy_bitlocker_gate_reprobes_latest_snapshot() {
        let t = valid_task_for_test();
        let mut calls = 0usize;
        let mut log = |_s: &str| {};
        // 第一次探测快照安全，第二次模拟检查后状态变化（依赖分区变为“可访问但仍加密”）
        // → fresh gate 必须重新探测并阻止，不能复用旧快照。
        let ok = check_deploy_bitlocker_fresh(
            || {
                calls += 1;
                Ok(bl_disks(Some(false), false, Some(false), false))
            },
            &t,
            'D',
            &mut log,
        );
        assert!(ok.is_ok(), "{ok:?}");
        assert_eq!(calls, 1);
        let err = check_deploy_bitlocker_fresh(
            || {
                calls += 1;
                Ok(bl_disks(Some(false), false, Some(true), false))
            },
            &t,
            'D',
            &mut log,
        )
        .expect_err("刷新后的快照必须重新执行 fail-closed 检查");
        assert!(calls == 2);
        assert!(err.contains("先检查后格式化"), "{err}");
        assert!(err.contains("未格式化 C:"), "{err}");
        // 目标布局刷新失败也直接阻止。
        let err = check_deploy_bitlocker_fresh(
            || Err("找不到目标磁盘".to_string()),
            &t,
            'D',
            &mut log,
        )
        .expect_err("刷新探测失败必须阻止");
        assert!(err.contains("找不到目标磁盘"), "{err}");
    }

    #[test]
    fn bitlocker_part_classification_is_fail_closed() {
        use crate::hw::PartInfo;
        let p = PartInfo::default();
        assert_eq!(classify_bitlocker_part(&p), BitlockerPartState::Unknown);
        assert_eq!(
            classify_bitlocker_part(&PartInfo { bitlocker: Some(false), ..Default::default() }),
            BitlockerPartState::Unencrypted
        );
        assert_eq!(
            classify_bitlocker_part(&PartInfo { bitlocker: Some(true), ..Default::default() }),
            BitlockerPartState::Encrypted
        );
        assert_eq!(
            classify_bitlocker_part(&PartInfo {
                bitlocker: Some(true),
                locked: true,
                ..Default::default()
            }),
            BitlockerPartState::Locked
        );
    }

    #[test]
    fn target_layout_checks_offset_size_and_number() {
        let part = |offset: u64, size: u64, number: u32| crate::hw::PartInfo {
            offset,
            size,
            number,
            kind: crate::hw::PartKind::Data,
            ..Default::default()
        };
        let disk = crate::hw::DiskInfo {
            index: 1,
            parts: vec![part(0, 100, 1), part(1024, 4096, 3)],
            ..Default::default()
        };
        let mut t = valid_task_for_test();
        assert!(validate_target_layout(&disk, &t).is_ok());
        t.target_offset = 512;
        assert!(validate_target_layout(&disk, &t)
            .unwrap_err()
            .contains("offset=512"));
        let mut t2 = valid_task_for_test();
        t2.target_part = 2;
        assert!(validate_target_layout(&disk, &t2)
            .unwrap_err()
            .contains("序号"));
    }

    #[test]
    fn target_disk_relocate_requires_single_signature_match() {
        let mk = |i: u32| crate::hw::DiskInfo {
            index: i,
            ..Default::default()
        };
        let disks = vec![mk(1), mk(2)];
        let both = |i: u32| (i == 1 || i == 2).then_some(7);
        assert_eq!(
            select_target_disk(&disks, 0, 7, &both),
            Err("发现 2 块磁盘具有相同签名 0x7，无法唯一确认目标，已中止".into())
        );
        let only2 = |i: u32| (i == 2).then_some(7);
        assert_eq!(select_target_disk(&disks, 0, 7, &only2), Ok(2));
        let none = |_i: u32| None;
        assert!(select_target_disk(&disks, 0, 7, &none).is_err());
    }

    #[test]
    fn format_partition_rejects_control_chars_before_running_tools() {
        let mut logs = 0;
        let e = format_partition('Z', "Windows\nclean", &mut |_| logs += 1).unwrap_err();
        assert!(e.contains("卷标无效"));
        assert_eq!(logs, 0);
    }

    #[test]
    fn find_guid_parses_bcd_output() {
        let cn = "已成功创建项 {2fc43d4c-cdd3-11f1-94c3-f02f74b07dad}。";
        assert_eq!(
            crate::peboot::find_guid(cn).as_deref(),
            Some("{2fc43d4c-cdd3-11f1-94c3-f02f74b07dad}")
        );
        let en = "The entry was successfully copied to {2fc43d4c-cdd3-11f1-94c3-f02f74b07dad}.";
        assert_eq!(
            crate::peboot::find_guid(en).as_deref(),
            Some("{2fc43d4c-cdd3-11f1-94c3-f02f74b07dad}")
        );
        assert!(crate::peboot::find_guid("已成功创建项 {not-a-guid}。").is_none());
        // 修复箱入口解析必须命中 description 精确为 Palingenesis PE Rescue 的 osloader，
        // 不能把 "Palingenesis PE Rescue ramdisk" 设备对象当成入口。
        let enum_out = "\
标识符                  {bootmgr}\n\
description             Windows Boot Manager\n\
\n\
标识符                  {11111111-2222-3333-4444-555555555555}\n\
description             Palingenesis PE Rescue ramdisk\n\
ramdisksdidevice        partition=D:\n\
\n\
标识符                  {aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}\n\
description             Palingenesis PE Rescue\n\
device                  ramdisk=[D:]\\Palingenesis\\rescue\\pe.wim,{11111111-2222-3333-4444-555555555555}\n";
        let (id, block) = rescue_osloader(enum_out).expect("应定位到修复箱入口");
        assert_eq!(id, "{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}");
        assert!(block.contains("Palingenesis\\rescue\\pe.wim"));
        assert!(!id.contains("11111111"));
        assert_eq!(bcd_blocks(enum_out).len(), 3);
    }

    #[test]
    fn mbr_active_script_clears_other_actives_before_target() {
        let s = mbr_active_script(2, 3, &[1, 3, 4]);
        assert!(s.starts_with("select disk 2\r\n"));
        // 目标 3 不能被 inactive；同盘其他 active 1/4 必须先清掉。
        assert!(s.contains("select partition 1\r\ninactive\r\n"));
        assert!(s.contains("select partition 4\r\ninactive\r\n"));
        assert!(!s.contains("select partition 3\r\ninactive"));
        assert!(s.ends_with("select partition 3\r\nactive\r\n"));
    }

    #[test]
    fn failure_message_appends_real_log_path_once() {
        let path = r"D:\Palingenesis\logs\pe-20261218-1200.log";
        let msg = failure_with_log_path("应用映像失败：wimlib 返回非 0（退出码 1）", path);
        assert_eq!(
            msg,
            format!("应用映像失败：wimlib 返回非 0（退出码 1）；详细日志见 {path}")
        );
        assert!(!msg.contains("详见日志"));
        // 已有路径/无路径时不重复拼接。
        let already = format!("应用映像失败；详细日志见 {path}");
        assert_eq!(failure_with_log_path(&already, path), already);
        assert_eq!(
            failure_with_log_path("格式化 C: 失败", ""),
            "格式化 C: 失败"
        );
        assert_eq!(
            failure_with_log_path("", path),
            format!("部署失败；详细日志见 {path}")
        );
    }

    #[test]
    fn reg_fallback_runtime_message_matches_brief() {
        assert_eq!(
            crate::options::REG_FALLBACK_RUNTIME_MSG,
            "已自动回退到存储分区默认目录，正在写入离线注册表…"
        );
    }

    /// P1-01：stderr 读取器必须把不带换行的最后一行也发出来，不能因为没遇到 \r/\n 就丢。
    #[test]
    fn pump_stderr_flushes_trailing_line_without_newline() {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel::<String>();
        let data =
            b"Extracting file data: 37% done\rsecond line\nwimlib: final error without newline"
                .to_vec();
        super::pump_stderr(std::io::Cursor::new(data), tx);
        let lines: Vec<String> = rx.try_iter().collect();
        assert_eq!(lines.len(), 3, "lines={lines:?}");
        assert!(lines[0].contains("37%"), "{}", lines[0]);
        assert_eq!(lines[1], "second line");
        assert_eq!(lines[2], "wimlib: final error without newline");
    }

    /// P1-01：子进程退出后必须等 reader join 再收队列，最后一行 stderr（不带换行）要进日志。
    #[test]
    fn cli_apply_logs_trailing_stderr_line_after_child_exit() {
        let dir = std::env::temp_dir().join(format!("pal-cli-stderr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("fake-wimlib.cmd");
        std::fs::write(
            &shim,
            "@echo off\r\necho(wimlib: earlier diagnostic 1>&2\r\nset /p \"=wimlib: final error without newline\" <nul 1>&2\r\nexit /b 7\r\n",
        )
        .unwrap();
        let shim_s = shim.to_string_lossy().to_string();
        let dest_s = dir.join("dest").to_string_lossy().to_string();
        let mut logs: Vec<String> = Vec::new();
        let mut log = |line: &str| logs.push(line.to_string());
        let mut prog = |_pct: f32, _msg: &str| {};
        let r = super::run_wimlib_cli_apply(
            &shim_s,
            "fake-image.wim",
            &[],
            1,
            &dest_s,
            'Z',
            0,
            0,
            &mut log,
            &mut prog,
        );
        let e = r.unwrap_err();
        assert!(e.contains("退出码 7"), "{e}");
        let all = logs.join("\n");
        assert!(all.contains("earlier diagnostic"), "logs={all}");
        assert!(
            all.contains("wimlib: final error without newline"),
            "最后一行 stderr 被丢了：logs={all}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-01：库解压成功/失败都以暂存目录隔离；合并要把暂存内容并入卷根并保留旧文件。
    #[test]
    fn promote_staged_tree_merges_into_root_and_removes_staging() {
        let base = std::env::temp_dir().join(format!("pal-stage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let staging = base.join("staging");
        std::fs::create_dir_all(root.join("Windows")).unwrap();
        std::fs::write(root.join("Windows").join("old.txt"), b"old").unwrap();
        std::fs::write(root.join("bootmgr"), b"old bootmgr").unwrap();
        std::fs::create_dir_all(staging.join("Windows").join("System32")).unwrap();
        std::fs::write(
            staging.join("Windows").join("System32").join("new.dll"),
            b"new",
        )
        .unwrap();
        std::fs::write(staging.join("Windows").join("new.txt"), b"new2").unwrap();
        std::fs::create_dir_all(staging.join("Users").join("Public")).unwrap();
        std::fs::write(
            staging.join("Users").join("Public").join("desktop.ini"),
            b"ini",
        )
        .unwrap();
        std::fs::write(staging.join("bootmgr"), b"new bootmgr").unwrap();
        super::promote_staged_tree(&staging, &root).unwrap();
        assert!(!staging.exists(), "promote 后应删除空暂存目录");
        assert_eq!(
            std::fs::read(root.join("Windows").join("old.txt")).unwrap(),
            b"old"
        );
        assert_eq!(
            std::fs::read(root.join("Windows").join("System32").join("new.dll")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(root.join("Windows").join("new.txt")).unwrap(),
            b"new2"
        );
        assert_eq!(
            std::fs::read(root.join("Users").join("Public").join("desktop.ini")).unwrap(),
            b"ini"
        );
        assert_eq!(std::fs::read(root.join("bootmgr")).unwrap(), b"new bootmgr");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// P1-01：暂存目录守卫在 Drop 时清理半成品目录。
    #[test]
    fn staging_dir_guard_removes_partial_directory() {
        let base = std::env::temp_dir().join(format!("pal-stage-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let path = base.join("staging");
        std::fs::create_dir_all(path.join("Windows")).unwrap();
        std::fs::write(path.join("Windows").join("partial"), b"x").unwrap();
        {
            let guard = super::StagingDir {
                path: path.clone(),
                cleanup: true,
            };
            assert!(guard.path().exists());
        }
        assert!(!path.exists(), "StagingDir Drop 必须清理失败的暂存目录");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// P1-16：free_letter 用真实盘符位图：空光驱占用的盘符不能再被选中。
    #[test]
    fn free_letter_uses_drive_bitmap_including_empty_optical_drive() {
        let base = (1u32 << 0) | (1u32 << 1) | (1u32 << 2); // A/B/C 已用
        assert_eq!(super::free_letter_from_mask(base), Some('Z'));
        // Z 位被占用（可能是空光驱 / 脱机卷）→ 必须退到 Y。
        assert_eq!(super::free_letter_from_mask(base | (1u32 << 25)), Some('Y'));
        assert_eq!(
            super::free_letter_from_mask(base | (1u32 << 25) | (1u32 << 24)),
            Some('X')
        );
        // D..Z 全部占用：没有空闲盘符，不能返回被占用的盘符。
        assert_eq!(super::free_letter_from_mask(u32::MAX), None);
        assert_eq!(super::free_letter_from_mask(0), Some('Z'));
    }

    /// P1-15：deploy 不能把硬件枚举失败当成空硬件列表继续。
    #[test]
    fn driver_hardware_enumeration_error_is_not_treated_as_no_drivers() {
        let e =
            super::resolve_driver_hardware_ids(true, || Err("SetupDi 失败".into())).unwrap_err();
        assert!(e.contains("SetupDi 失败"), "{e}");
        assert!(e.contains("已中止"), "{e}");
        let ok =
            super::resolve_driver_hardware_ids(true, || Ok(vec!["PCI\\VEN_8086&DEV_9A0B".into()]))
                .unwrap();
        assert_eq!(ok.len(), 1);
        // 真的枚举成功且为空，才允许得到空列表。
        let empty = super::resolve_driver_hardware_ids(true, || Ok(Vec::new())).unwrap();
        assert!(empty.is_empty());
        // 不需要按硬件匹配（手动强制）时不应调用枚举，也不必失败。
        let called = std::cell::Cell::new(false);
        let skipped = super::resolve_driver_hardware_ids(false, || {
            called.set(true);
            Err("不应调用".into())
        })
        .unwrap();
        assert!(skipped.is_empty());
        assert!(!called.get());
    }

    #[test]
    fn release_label_maps_known_builds_and_unknown_fallback() {
        assert_eq!(release_label_for_build(22000), "21H2");
        assert_eq!(release_label_for_build(22621), "22H2");
        assert_eq!(release_label_for_build(22631), "23H2");
        assert_eq!(release_label_for_build(26100), "24H2");
        assert_eq!(release_label_for_build(26200), "25H2");
        assert_eq!(release_label_for_build(19044), "22H2");
        assert_eq!(release_label_for_build(19045), "22H2");
        assert_eq!(release_label_for_build(0), "");
        assert_eq!(release_label_for_build(99999), "build 99999");
    }

    #[test]
    fn winpe_reboot_prefers_wpeutil_spawn_before_native() {
        let pe = reboot_steps(true);
        assert_eq!(pe[0], RebootStep::WpeutilSpawn);
        assert_eq!(pe[1], RebootStep::ShutdownSpawn);
        assert_eq!(pe[2], RebootStep::Native);
        assert_eq!(pe[3], RebootStep::WpeutilWait);
        assert_eq!(pe[4], RebootStep::ShutdownWait);
        let desktop = reboot_steps(false);
        assert_eq!(desktop, &[RebootStep::Native, RebootStep::ShutdownWait]);
    }

    #[test]
    fn task_identity_fills_edition_release_disk_and_volume() {
        let mut g = PeProgress::default();
        let task = Task {
            edition: "Windows 11 专业版".into(),
            target_os_build: 22631,
            target_disk: 2,
            target_vol: "D:".into(),
            ..Default::default()
        };
        apply_task_identity(&mut g, &task);
        assert_eq!(g.edition_name, "Windows 11 专业版");
        assert_eq!(g.release_label, "23H2");
        assert_eq!(g.target_disk, 2);
        assert_eq!(g.target_vol, "D:");

        let fallback = Task {
            edition: "   ".into(),
            target_os_build: 0,
            target_disk: 0,
            target_vol: "".into(),
            ..Default::default()
        };
        let mut g2 = PeProgress::default();
        apply_task_identity(&mut g2, &fallback);
        assert_eq!(g2.edition_name, "Windows");
        assert_eq!(g2.release_label, "");
        assert_eq!(g2.target_vol, "C:");
    }
}
