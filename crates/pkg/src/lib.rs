//! Dyad 包管理 v0（docs/包管理_v0.md）
//!
//! manifest（dyad.toml）/ 锁文件（dyad.lock）/ 手写 semver / 本地 registry + git 过渡。
//! 依赖语义 = 拼接：依赖包顶层声明拼进主程序（拓扑序，依赖在前），checker/interp/VM 零改动。
//!
//! E 码：E_MANIFEST / E_LOCK / E_SEMVER / E_CONFLICT / E_CYCLE / E_MISSING /
//!       E_USE_ITEM / E_DUP / E_HASH / E_PUBLISH（§7，字符串消息呈现）

pub mod hash;
pub mod lock;
pub mod manifest;
pub mod registry;
pub mod resolve;
pub mod semver;

pub use lock::LockEntry;
pub use manifest::{parse_manifest, Dep, DepSource, Manifest};
pub use resolve::{resolve_project, ResolvedPkg};
pub use semver::{parse_req, parse_version, Req, Version};

/// 测试专用：DYAD_REGISTRY/DYAD_CACHE 环境变量互斥（同二进制内并行测试互踩）
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
