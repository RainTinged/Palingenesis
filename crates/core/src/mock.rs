//! 共享常量与演示数据：运行上下文 `Ctx`、目标系统 `OsVer`、部署检查项 `Check`、下载目录 `DL_SYSTEMS`。
//! 真实磁盘枚举 / 镜像扫描 / 目标分区已迁到 `hw` / `images` / `target`；部署执行仍在后续里程碑。
//! 纪律：零假象——本地镜像不显示"SHA-256 通过"；锁定原因直接给出。

/// 演示运行上下文（真实环境由 env::is_winpe 决定；--pe / --pe-task 仅供 UI 验收）。
#[derive(Clone, Copy, PartialEq)]
pub enum Ctx {
    Desktop,
    PeFresh,
    PeTask,
}

/// 目标系统版本。
#[derive(Clone, Copy, PartialEq)]
pub enum OsVer {
    Win7,
    Win10,
    Win11,
}

impl OsVer {
    pub fn num(self) -> &'static str {
        match self {
            OsVer::Win7 => "7",
            OsVer::Win10 => "10",
            OsVer::Win11 => "11",
        }
    }
    pub fn editions(self) -> &'static [&'static str] {
        match self {
            OsVer::Win7 => &["旗舰版", "专业版", "家庭高级版", "家庭普通版"],
            // 与镜像行「N 个版本」一致：Win10 多版本 ISO 为 8 个，Win11 为 6 个。
            OsVer::Win10 => &[
                "专业版",
                "教育版",
                "家庭中国版",
                "企业版 LTSC",
                "家庭版",
                "专业教育版",
                "专业工作站版",
                "企业版",
            ],
            OsVer::Win11 => &[
                "专业版",
                "家庭版",
                "教育版",
                "专业教育版",
                "专业工作站版",
                "企业版",
            ],
        }
    }
}

/// 部署前检查项（HANDOFF §6 不变量）。
pub struct Check {
    pub title: &'static str,
    pub ok: bool,
    pub note: String,
}

// ============ 镜像下载（三栏：系统 / 版本 / 详情）============
// 占位数据：版本号 / 发布日期 / 大小 / SHA-256 均待接入官方下载源后替换。
// 界面对拿不到的字段一律显示「待获取」，不得编造。

/// 一条可下载的版本。
pub struct DlVersion {
    pub v: &'static str,
    pub build: &'static str,
    pub date: &'static str,
    pub size: &'static str,
    /// 推荐版本（表内打「推荐」标签，详情默认选中）
    pub rec: bool,
    /// 生命周期：0 支持中 / 1 已结束支持
    pub life: u8,
    pub life_text: &'static str,
    pub file: &'static str,
    /// ISO 直链（微软官方 CDN）。空 = 链接待提供 → 界面显示「链接待获取」且下载按钮禁用。
    /// 填好后可用 `--dl-probe <url>` 校验（状态码 / 大小 / 是否支持 Range 续传）。
    pub url: &'static str,
    /// 官方 SHA-256（空 = 待获取）
    pub sha256: &'static str,
}

/// 一个系统（左栏条目）。
pub struct DlSystem {
    pub name: &'static str,
    /// 0 支持中 / 1 已结束支持 / 2 支持已结束（无公开下载）
    pub life: u8,
    pub life_text: &'static str,
    /// 左栏第二行：最新版本 · 大小
    pub latest: &'static str,
    /// PE 维护环境：下载落到 <exe>\PE\，完成后去「PE 写入」
    pub pe: bool,
    pub versions: &'static [DlVersion],
}

pub const DL_SYSTEMS: &[DlSystem] = &[
    DlSystem {
        name: "Windows 11",
        life: 0,
        life_text: "支持中",
        latest: "26H2 · 5.98 GB",
        pe: false,
        versions: &[
            DlVersion { v: "26H2", build: "26300.9974", date: "2026-11-09", size: "5.98 GB", rec: true, life: 0, life_text: "支持中", file: "26300.9974.261109-1159.26h2_ge_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", url: "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/ddb1d801-8fc1-43d6-9e66-be226221378b/26300.9974.261109-1159.26h2_ge_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", sha256: "" },
            DlVersion { v: "25H2", build: "26200.9457", date: "2025-09-30", size: "5.90 GB", rec: false, life: 0, life_text: "支持中", file: "26200.9457.260913-0221.25h2_ge_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", url: "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/0b34c475-1b2c-46c2-a22f-361562003d8d/26200.9457.260913-0221.25h2_ge_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", sha256: "" },
            DlVersion { v: "24H2", build: "26100.4349", date: "2024-10-01", size: "4.37 GB", rec: false, life: 0, life_text: "企业版支持", file: "26100.4349.250607-1500.ge_release_svc_refresh_CLIENTBUSINESS_VOL_x64FRE_zh-cn.esd", url: "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/471ba147-8ecc-4062-b858-1ce5b706b822/26100.4349.250607-1500.ge_release_svc_refresh_CLIENTBUSINESS_VOL_x64FRE_zh-cn.esd", sha256: "" },
            DlVersion { v: "23H2", build: "22631.4169", date: "2023-10-31", size: "5.94 GB", rec: false, life: 1, life_text: "已结束支持", file: "Win11_23H2_Chinese_Simplified_x64.iso", url: "", sha256: "" },
        ],
    },
    DlSystem {
        name: "Windows 10",
        life: 1,
        life_text: "已结束支持",
        latest: "22H2 · 3.90 GB",
        pe: false,
        versions: &[
            DlVersion { v: "22H2", build: "19045.3803", date: "2022-10-18", size: "3.90 GB", rec: true, life: 1, life_text: "已结束支持", file: "19045.3803.231204-0204.22h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", url: "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/04dcfb20-5583-43e7-8be1-30501b0a1c6e/19045.3803.231204-0204.22h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", sha256: "" },
            DlVersion { v: "21H2", build: "19044.1288", date: "2021-11-16", size: "3.65 GB", rec: false, life: 1, life_text: "已结束支持", file: "19044.1288.211006-0501.21h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", url: "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/e7aa8b81-ee80-4b52-8f04-c364f0ce1af1/19044.1288.211006-0501.21h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd", sha256: "" },
        ],
    },
    DlSystem {
        name: "Windows 7",
        life: 2,
        life_text: "支持已结束",
        latest: "已停止公开下载",
        pe: false,
        versions: &[],
    },
    // 第四类：PE 维护环境（不在 Windows 版本序列里，tab 上单独分组）
    // 内置 PE 列表仅 FirPE 1.9.3（温鑫PE、HotPE 已移除）；PE 写入页的 st_vers 从这里的 PE 项派生。
    // 无可靠 SHA-256：sha256 保持空串，不得编造；下载后的校验走文件可读性与 WIM/ISO 候选校验。
    DlSystem {
        name: "PE",
        life: 0,
        life_text: "可用",
        latest: "FirPE 1.9.3",
        pe: true,
        versions: &[
            DlVersion { v: "FirPE", build: "V1.9.3", date: "—", size: "1.12 GB", rec: false, life: 0, life_text: "可用", file: "FirPE-V1.9.3.iso", url: "https://pan.sysvp.cn/f/3vDTW/FirPE-V1.9.3.iso", sha256: "" },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    /// P2-01：内置下载源不得用明文 HTTP（本地回环只允许测试下载器显式放行）。
    #[test]
    fn builtin_download_urls_use_https() {
        for sys in DL_SYSTEMS {
            for v in sys.versions {
                assert!(
                    !v.url.starts_with("http://"),
                    "{} {} 仍是明文 HTTP：{}",
                    sys.name,
                    v.v,
                    v.url
                );
                assert!(
                    v.url.is_empty() || v.url.starts_with("https://"),
                    "{} {} 的 URL 不是 https：{}",
                    sys.name,
                    v.v,
                    v.url
                );
            }
        }
    }

    /// P2-01：无官方固定哈希时保持空串（P0 的“未校验”状态），不得用任意哈希充数。
    /// 拿到官方 SHA-256 回填后，第一条会失败并提醒同步更新“未校验”相关断言。
    #[test]
    fn missing_official_hashes_stay_empty_not_fabricated() {
        for sys in DL_SYSTEMS {
            for v in sys.versions {
                if v.sha256.is_empty() {
                    continue;
                }
                assert_eq!(v.sha256.len(), 64, "{} {} 哈希长度应为 64", sys.name, v.v);
                assert!(
                    v.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                    "{} {} 哈希不是十六进制",
                    sys.name,
                    v.v
                );
            }
        }
        let windows_missing = DL_SYSTEMS
            .iter()
            .filter(|s| s.name.starts_with("Windows"))
            .flat_map(|s| s.versions.iter())
            .all(|v| v.sha256.is_empty());
        assert!(
            windows_missing,
            "若已取得官方哈希，请同步更新此断言与 UI 的未校验提示测试"
        );
    }
}
