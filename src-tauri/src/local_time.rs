// Minutes east of UTC on this PC at a UTC instant (epoch milliseconds), following the time-zone rules
// the OS has for that date, including daylight saving. Days in Today and the command line are local days.
#[cfg(windows)]
pub fn offset_minutes(utc_millis: i64) -> i32 {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{
            FileTimeToSystemTime, GetDynamicTimeZoneInformation, SystemTimeToFileTime,
            SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION,
        },
    };
    // FILETIME counts 100-nanosecond intervals since 1601-01-01.
    const EPOCH_DIFFERENCE_MILLIS: i64 = 11_644_473_600_000;
    let ticks = (utc_millis + EPOCH_DIFFERENCE_MILLIS).max(0) as u64 * 10_000;
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut universal: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut converted = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut zone: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer refers to a live, correctly sized local.
    let ok = unsafe {
        GetDynamicTimeZoneInformation(&mut zone) != u32::MAX
            && FileTimeToSystemTime(&utc, &mut universal) != 0
            && SystemTimeToTzSpecificLocalTimeEx(&zone, &universal, &mut local) != 0
            && SystemTimeToFileTime(&local, &mut converted) != 0
    };
    if !ok {
        return 0;
    }
    let local_ticks = ((converted.dwHighDateTime as u64) << 32) | converted.dwLowDateTime as u64;
    ((local_ticks / 10_000) as i64 - EPOCH_DIFFERENCE_MILLIS - utc_millis).div_euclid(60_000) as i32
}

#[cfg(not(windows))]
pub fn offset_minutes(utc_millis: i64) -> i32 {
    chrono::DateTime::from_timestamp_millis(utc_millis)
        .map(|utc| utc.with_timezone(&chrono::Local).offset().local_minus_utc() / 60)
        .unwrap_or(0)
}
