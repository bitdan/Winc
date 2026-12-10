//! 连接令牌：写进锁文件，`claude` 握手时原样带回，挡住本机其他进程的连接。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

/// 生成一个 UUID 形式的随机令牌。
///
/// 随机性来自标准库的 [`RandomState`]：每个线程第一次创建它时从系统随机源取一对 `SipHash` 密钥，
/// 之后每新建一个实例，密钥都在此基础上递增，因此不同实例的结果互不相同。这里不需要密码学强度，
/// 只是让本机其他进程猜不到。
///
/// 时间戳和进程号只是额外混进去的输入，即使系统时钟出错（返回 0），令牌依然随机。
pub(crate) fn new_token() -> String {
    // 当前时间（纳秒）。时钟早于 1970 年时退回 0，不报错。
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // 生成 64 位随机数：每次调用都新建一个 `RandomState`，用它的随机密钥对
    // 「时间 + 进程号 + salt」做哈希。salt 保证同一时刻的两次调用输入也不同。
    let word = |salt: u64| {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(now);
        h.write_u32(std::process::id());
        h.write_u64(salt);
        h.finish()
    };
    // 两个 64 位凑成 128 位，正好是 32 个十六进制字符（`{:016x}` 补零到 16 位）。
    let (a, b) = (word(1), word(2));
    let hex = format!("{a:016x}{b:016x}");
    // 按 UUID 的 8-4-4-4-12 分段加连字符，共 36 个字符。只是借用格式，
    // 没有设置版本位和变体位，所以不是标准的 v4 UUID。
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_look_like_uuids_and_differ() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 36);
        assert_eq!(a.matches('-').count(), 4);
        assert_ne!(a, b);
    }
}
