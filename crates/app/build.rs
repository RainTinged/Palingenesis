//! 内嵌应用 manifest：
//! - DPI：PerMonitorV2（Win10 1703+），旧系统回退 system DPI aware（Win7 兼容）
//! - 权限：release 构建 requireAdministrator（装机工具必须管理员）；
//!   debug 保持 asInvoker，避免开发时每次运行弹 UAC。
//!
//! 另外把 `assets/app.ico` 作为 RT_GROUP_ICON / RT_ICON 资源写进 exe：
//! 这里没有 rc.exe（没装 Windows SDK），所以自己生成带 `.rsrc` 段的 COFF 对象，
//! 再作为链接输入交给 link.exe —— 做法参考 embed-manifest 的实现。

use std::io::Write;

fn main() {
    let mut manifest = embed_manifest::new_manifest("Palingenesis.App");
    manifest = manifest.dpi_awareness(embed_manifest::manifest::DpiAwareness::PerMonitorV2);
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        manifest = manifest.requested_execution_level(
            embed_manifest::manifest::ExecutionLevel::RequireAdministrator,
        );
    }
    embed_manifest::embed_manifest(manifest).expect("embed manifest failed");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    // 应用图标
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/app.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if icon.is_file() {
        if let Ok(out) = std::env::var("OUT_DIR") {
            match build_icon_object(&icon, std::path::Path::new(&out)) {
                Ok(obj) => println!("cargo:rustc-link-arg-bins={}", obj.display()),
                Err(e) => println!("cargo:warning=图标嵌入失败：{e}"),
            }
        }
    }

    // 把随包工具复制到 target\<profile>\Tools\（发布包同样把工具收在 Tools\ 子目录）。
    // OUT_DIR = target\<profile>\build\<pkg>-<hash>\out，用 PROFILE 精确定位 target\<profile>。
    if let Ok(out) = std::env::var("OUT_DIR") {
        let profile = std::env::var("PROFILE").unwrap_or_default();
        let profile_dir = std::path::Path::new(&out)
            .ancestors()
            .find(|p| p.file_name().and_then(|s| s.to_str()) == Some(profile.as_str()));
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        if let Some(dir) = profile_dir {
            let tools_dir = dir.join("Tools");
            std::fs::create_dir_all(&tools_dir)
                .unwrap_or_else(|e| panic!("创建随包工具目录 {} 失败：{e}", tools_dir.display()));
            // 随包工具是发布运行的前提（vendor/ 已纳入版本控制）：缺失或复制失败必须让构建失败，
            // 不能像之前那样 `let _ = copy` 静默留下一个缺少 wimlib/aria2 的包。
            let tools = [
                (
                    manifest_dir.join("../../vendor/wimlib/libwim-15.dll"),
                    tools_dir.join("libwim-15.dll"),
                ),
                (
                    manifest_dir.join("../../vendor/wimlib/wimlib-imagex.exe"),
                    tools_dir.join("wimlib-imagex.exe"),
                ),
                (
                    manifest_dir.join("../../vendor/aria2/aria2c.exe"),
                    tools_dir.join("aria2c.exe"),
                ),
            ];
            for (src, dst) in tools {
                println!("cargo:rerun-if-changed={}", src.display());
                if !src.is_file() {
                    panic!(
                        "缺少随包工具 {}（发布包需要它；请恢复 vendor 目录）",
                        src.display()
                    );
                }
                std::fs::copy(&src, &dst).unwrap_or_else(|e| {
                    panic!(
                        "复制随包工具 {} → {} 失败：{e}",
                        src.display(),
                        dst.display()
                    )
                });
            }
        }
    }
}

// ---------------------------------------------------------------- 图标资源

struct IcoImage {
    w: u8,
    h: u8,
    bpp: u16,
    data: Vec<u8>,
}

/// 解析 .ico（只支持 PNG/位图条目，按目录里的字节长度原样搬运）。
fn parse_ico(bytes: &[u8]) -> Result<Vec<IcoImage>, String> {
    if bytes.len() < 6 || u16::from_le_bytes([bytes[0], bytes[1]]) != 0 {
        return Err("不是 ICO 文件".into());
    }
    let count = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + i * 16;
        if e + 16 > bytes.len() {
            return Err("ICO 目录越界".into());
        }
        let w = bytes[e];
        let h = bytes[e + 1];
        let bpp = u16::from_le_bytes([bytes[e + 6], bytes[e + 7]]);
        let size =
            u32::from_le_bytes([bytes[e + 8], bytes[e + 9], bytes[e + 10], bytes[e + 11]]) as usize;
        let off = u32::from_le_bytes([bytes[e + 12], bytes[e + 13], bytes[e + 14], bytes[e + 15]])
            as usize;
        if off + size > bytes.len() {
            return Err("ICO 数据越界".into());
        }
        out.push(IcoImage {
            w,
            h,
            bpp,
            data: bytes[off..off + size].to_vec(),
        });
    }
    Ok(out)
}

/// 生成只含 .rsrc 段的 COFF 对象（资源少，直接按字节拼）。
fn build_icon_object(
    ico_path: &std::path::Path,
    out_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let imgs = parse_ico(&std::fs::read(ico_path).map_err(|e| e.to_string())?)?;
    let n = imgs.len();
    if n == 0 {
        return Err("ICO 里没有图像".into());
    }

    // 目录布局（全部相对 .rsrc 段起点）
    let t3 = 32usize; // root 表 16 + 2 项 16
    let t3_size = 16 + 8 * n;
    let t14 = t3 + t3_size;
    let t14_size = 16 + 8;
    let de_start = t14 + t14_size;
    let t3_de = de_start;
    let t14_de = de_start + 16 * n;

    // 图标数据 blob 偏移
    let mut blob = (t14_de + 16 + 3) & !3;
    let mut icon_off = Vec::with_capacity(n);
    for im in &imgs {
        icon_off.push(blob);
        blob = (blob + im.data.len() + 3) & !3;
    }
    let group_off = blob;
    // GRPICONDIR：reserved/type/count + 每项 14 字节
    let mut group: Vec<u8> = Vec::with_capacity(6 + 14 * n);
    group.extend_from_slice(&[0u8, 0, 1, 0]);
    group.extend_from_slice(&(n as u16).to_le_bytes());
    for (i, im) in imgs.iter().enumerate() {
        group.push(im.w);
        group.push(im.h);
        group.push(0); // color count
        group.push(0); // reserved
        group.extend_from_slice(&1u16.to_le_bytes()); // planes
        group.extend_from_slice(&im.bpp.to_le_bytes());
        group.extend_from_slice(&(im.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&((i as u16) + 1).to_le_bytes()); // 对应 RT_ICON 的 id
    }
    let total = group_off + group.len();

    // ---- 组装 .rsrc 段 ----
    let mut sec: Vec<u8> = vec![0; total];
    // root 目录
    sec[0..16].copy_from_slice(&dir_table(2));
    sec[16..24].copy_from_slice(&dir_entry(3, t3 as u32, true));
    sec[24..32].copy_from_slice(&dir_entry(14, t14 as u32, true));
    // type 3（RT_ICON）
    sec[t3..t3 + 16].copy_from_slice(&dir_table(n as u16));
    for i in 0..n {
        let at = t3 + 16 + i * 8;
        sec[at..at + 8].copy_from_slice(&dir_entry((i as u32) + 1, (t3_de + i * 16) as u32, false));
    }
    // type 14（RT_GROUP_ICON）
    sec[t14..t14 + 16].copy_from_slice(&dir_table(1));
    sec[t14 + 16..t14 + 24].copy_from_slice(&dir_entry(1, t14_de as u32, false));
    // 数据项（RVA 由链接器用重定位补上，这里先写段内偏移）
    let mut relocs = Vec::new();
    for (i, im) in imgs.iter().enumerate() {
        let at = t3_de + i * 16;
        sec[at..at + 16].copy_from_slice(&data_entry(icon_off[i] as u32, im.data.len() as u32));
        relocs.push(at as u32);
        sec[icon_off[i]..icon_off[i] + im.data.len()].copy_from_slice(&im.data);
    }
    sec[t14_de..t14_de + 16].copy_from_slice(&data_entry(group_off as u32, group.len() as u32));
    relocs.push(t14_de as u32);
    sec[group_off..group_off + group.len()].copy_from_slice(&group);

    // ---- COFF 包装 ----
    let machine: u16 = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => 0xaa64,
        Ok("x86") => 0x014c,
        _ => 0x8664,
    };
    let reloc_type: u16 = match machine {
        0x014c => 7,
        0xaa64 => 2,
        _ => 3,
    };
    let mut obj: Vec<u8> = Vec::with_capacity(sec.len() + 512);
    obj.extend_from_slice(&[0u8; 60]); // 文件头 + 段表占位
    let sec_off = obj.len();
    obj.extend_from_slice(&sec);
    while !obj.len().is_multiple_of(8) {
        obj.push(0);
    }
    // 重定位：dir32 指向段符号（符号索引 0）
    let rel_off = obj.len();
    for r in &relocs {
        obj.extend_from_slice(&r.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes());
        obj.extend_from_slice(&reloc_type.to_le_bytes());
    }
    let rel_count = relocs.len() as u16;

    // 符号表：1 个 .rsrc 段符号 + 1 个 aux
    let sym_off = obj.len() as u32;
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // value
    obj.extend_from_slice(&1u16.to_le_bytes()); // section 1
    obj.extend_from_slice(&[0, 0, 3, 1]); // type=0, class=static, aux=1
    obj.extend_from_slice(&(sec.len() as u32).to_le_bytes()); // aux: length
    obj.extend_from_slice(&rel_count.to_le_bytes());
    obj.extend_from_slice(&[0u8; 12]);
    obj.extend_from_slice(&0u32.to_le_bytes()); // 空字符串表

    // 文件头（20 字节）
    // 可复现构建：COFF 时间戳不进哈希随机值。优先 SOURCE_DATE_EPOCH，未设置时用 0。
    let ts = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|s| s.min(u32::MAX as u64) as u32)
        .unwrap_or(0);
    let mut head: Vec<u8> = Vec::with_capacity(60);
    head.extend_from_slice(&machine.to_le_bytes());
    head.extend_from_slice(&1u16.to_le_bytes()); // 1 个段
    head.extend_from_slice(&ts.to_le_bytes());
    head.extend_from_slice(&sym_off.to_le_bytes());
    head.extend_from_slice(&2u32.to_le_bytes()); // 2 个符号（含 aux）
    head.extend_from_slice(&0u16.to_le_bytes()); // 可选头大小
    head.extend_from_slice(&0u16.to_le_bytes()); // characteristics
                                                 // 段头（40 字节）
    head.extend_from_slice(b".rsrc\0\0\0");
    head.extend_from_slice(&[0u8; 8]); // 虚拟大小 / 虚拟地址
    head.extend_from_slice(&(sec.len() as u32).to_le_bytes());
    head.extend_from_slice(&(sec_off as u32).to_le_bytes()); // 原始数据指针
    head.extend_from_slice(&(rel_off as u32).to_le_bytes()); // 重定位指针
    head.extend_from_slice(&0u32.to_le_bytes()); // 行号指针
    head.extend_from_slice(&rel_count.to_le_bytes());
    head.extend_from_slice(&0u16.to_le_bytes()); // 行号数
                                                 // .rsrc 常规只读初始化数据特性；与链接器 /MANIFEST:EMBED 生成的 .rsrc 一致
                                                 // （之前写 0xC0300040，两个 .rsrc 特性不同触发 LNK4078）。
    head.extend_from_slice(&[0x40, 0x00, 0x00, 0x40]); // IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ
    obj[0..60].copy_from_slice(&head);

    let path = out_dir.join("palingenesis-icon.obj");
    let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    f.write_all(&obj).map_err(|e| e.to_string())?;
    Ok(path)
}

fn dir_table(count: u16) -> [u8; 16] {
    let mut t = [0u8; 16];
    t[14..16].copy_from_slice(&count.to_le_bytes());
    t
}

fn dir_entry(id: u32, offset: u32, subdir: bool) -> [u8; 8] {
    let mut e = [0u8; 8];
    e[0..4].copy_from_slice(&id.to_le_bytes());
    let flag: u32 = if subdir { 0x8000_0000 } else { 0 };
    e[4..8].copy_from_slice(&((offset & 0x7fff_ffff) | flag).to_le_bytes());
    e
}

fn data_entry(rva: u32, size: u32) -> [u8; 16] {
    let mut e = [0u8; 16];
    e[0..4].copy_from_slice(&rva.to_le_bytes());
    e[4..8].copy_from_slice(&size.to_le_bytes());
    e
}
