//! 本机时区的时间。系统自带的 SQLite 没有编入时区换算，所以向 Windows 要。特性 `clock` 打开才编译。

const DAY_MS: i64 = 86_400_000;

/// 把 Unix 毫秒换成本机时区的，仍然从 1970 年数起。换算不了时原样返回。
pub fn local_ms(utc_ms: i64) -> i64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToLocalFileTime(utc: *const [u32; 2], local: *mut [u32; 2]) -> i32;
    }
    /// 100 纳秒一格，一毫秒有多少格。
    const MS: i64 = 10_000;
    /// 1601 年到 1970 年有多少格。
    const EPOCH: i64 = 116_444_736_000_000_000;
    let utc = utc_ms * MS + EPOCH;
    let mut local = [0; 2];
    // SAFETY: FILETIME 是两个 u32，低位在前；两个指针都指向本函数里的数组。
    let done = unsafe { FileTimeToLocalFileTime(&[utc as u32, (utc >> 32) as u32], &mut local) } != 0;
    if done { ((i64::from(local[1]) << 32 | i64::from(local[0])) - EPOCH).div_euclid(MS) } else { utc_ms }
}

/// 从 1970 年数的第几天。`ms` 是 [`local_ms`] 给的。
pub fn day(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

/// 日期写成 20261227 这样的数。`ms` 是 [`local_ms`] 给的。
pub fn date(ms: i64) -> i64 {
    // 从 0000 年 3 月 1 日数，闰日就在一年的最后。400 年是 146097 天。
    let days = day(ms) + 719_468;
    let (era, at) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (at - at / 1460 + at / 36_524 - at / 146_096) / 365;
    let rest = at - (365 * year + year / 4 - year / 100);
    let month = (5 * rest + 2) / 153;
    let first = (153 * month + 2) / 5;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    (era * 400 + year + next) * 10_000 + month * 100 + rest - first + 1
}
