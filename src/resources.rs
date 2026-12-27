use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use platform::{
    ThreadClock, lower_this_thread, process_cpu_time, resident_bytes, yield_to_interactive_programs,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resources {
    pub usable_cpus: usize,
    pub total_memory_bytes: u64,
    pub available_memory_bytes: u64,
    pub cpu_limit: String,
    pub memory_limit: String,
}

impl Resources {
    pub fn probe() -> Self {
        let mut resources = platform::probe();
        resources.usable_cpus = resources.usable_cpus.max(1);
        resources.available_memory_bytes = resources
            .available_memory_bytes
            .min(resources.total_memory_bytes);
        #[cfg(test)]
        {
            resources.available_memory_bytes = resources.total_memory_bytes;
        }
        resources
    }

    fn cap_memory(&mut self, limit: u64, left: u64, name: &str) {
        self.total_memory_bytes = self.total_memory_bytes.min(limit);
        self.lower_available(left, name);
    }

    fn lower_available(&mut self, left: u64, name: &str) {
        if left < self.available_memory_bytes {
            self.available_memory_bytes = left;
            self.memory_limit = name.to_string();
        }
    }
}

fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors()
        .find(|ancestor| ancestor.exists())
        .map(Path::to_path_buf)
}

pub fn free_disk(path: &Path) -> Option<u64> {
    platform::free_disk(&nearest_existing(path)?)
}

pub fn same_volume(left: &Path, right: &Path) -> bool {
    match (nearest_existing(left), nearest_existing(right)) {
        (Some(left), Some(right)) => platform::same_volume(&left, &right),
        _ => true,
    }
}

pub fn use_small_memory_pages() {
    #[cfg(target_os = "linux")]
    // SAFETY: the call takes these four integers and no pointer. Failure (a
    // kernel without the setting) leaves the system's default.
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

mod platform {
    #[cfg(target_os = "linux")]
    use std::path::{Component, PathBuf};
    use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};

    use super::Resources;

    pub(super) fn probe() -> Resources {
        let usable_cpus = std::thread::available_parallelism().map_or(1, usize::from);
        let mut resources = Resources {
            usable_cpus,
            cpu_limit: "affinity mask and CPU quota".to_string(),
            ..Resources::default()
        };
        memory(&mut resources);
        for (resource, name) in [
            (libc::RLIMIT_AS, "RLIMIT_AS"),
            (libc::RLIMIT_DATA, "RLIMIT_DATA"),
        ] {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `limit` is valid for the call.
            if unsafe { libc::getrlimit(resource, &raw mut limit) } == 0
                && limit.rlim_cur != libc::RLIM_INFINITY
            {
                resources.cap_memory(limit.rlim_cur, limit.rlim_cur, name);
            }
        }
        resources
    }

    #[cfg(target_os = "linux")]
    fn memory(resources: &mut Resources) {
        let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let field = |name: &str| {
            meminfo.lines().find_map(|line| {
                let kilobytes = line.strip_prefix(name)?.trim().strip_suffix("kB")?;
                kilobytes
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .map(|value| value << 10)
            })
        };
        resources.total_memory_bytes = field("MemTotal:").unwrap_or(0);
        resources.available_memory_bytes = field("MemAvailable:").unwrap_or(0);
        resources.memory_limit = "MemAvailable".to_string();
        if let Some((limit, left)) = cgroup_memory() {
            resources.cap_memory(limit, left, "cgroup memory limit");
        }
    }

    #[cfg(target_os = "linux")]
    fn cgroup_memory() -> Option<(u64, u64)> {
        let read = |path: &Path| std::fs::read_to_string(path).ok();
        cgroup_memory_from(
            &read(Path::new("/proc/self/cgroup"))?,
            &read(Path::new("/proc/self/mountinfo")).unwrap_or_default(),
            &read,
        )
    }

    #[cfg(target_os = "linux")]
    pub(super) fn cgroup_memory_from(
        groups: &str,
        mountinfo: &str,
        read: &dyn Fn(&Path) -> Option<String>,
    ) -> Option<(u64, u64)> {
        let number = |path: &Path| -> Option<u64> { read(path)?.trim().parse().ok() };
        let mounts: Vec<CgroupMount> = mountinfo.lines().filter_map(CgroupMount::parse).collect();
        let mut tightest: Option<(u64, u64)> = None;
        for line in groups.lines() {
            let mut parts = line.splitn(3, ':');
            let (Some(_), Some(controllers), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let v2 = controllers.is_empty();
            if !v2
                && !controllers
                    .split(',')
                    .any(|controller| controller == "memory")
            {
                continue;
            }
            let (limit_file, usage_file, inactive_file) = if v2 {
                ("memory.max", "memory.current", "inactive_file")
            } else {
                (
                    "memory.limit_in_bytes",
                    "memory.usage_in_bytes",
                    "total_inactive_file",
                )
            };
            let hierarchy: Vec<&CgroupMount> = mounts
                .iter()
                .filter(|mount| mount.v2 == v2 && (v2 || mount.memory))
                .collect();
            let mut walks: Vec<(PathBuf, &Path)> = hierarchy
                .iter()
                .filter_map(|mount| {
                    let relative = Path::new(path).strip_prefix(&mount.root).ok()?;
                    relative
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)))
                        .then(|| (mount.point.join(relative), mount.point.as_path()))
                })
                .collect();
            if walks.is_empty() {
                walks = hierarchy
                    .iter()
                    .map(|mount| (mount.point.clone(), mount.point.as_path()))
                    .collect();
            }
            for (mut directory, top) in walks {
                loop {
                    if let Some(limit) =
                        number(&directory.join(limit_file)).filter(|limit| *limit < 1 << 62)
                    {
                        let inactive = read(&directory.join("memory.stat"))
                            .and_then(|stat| {
                                stat.lines().find_map(|line| {
                                    let (key, value) = line.split_once(' ')?;
                                    (key == inactive_file).then(|| value.trim().parse().ok())?
                                })
                            })
                            .unwrap_or(0);
                        let used = number(&directory.join(usage_file))
                            .unwrap_or(0)
                            .saturating_sub(inactive);
                        let left = limit.saturating_sub(used);
                        if tightest.is_none_or(|(_, best)| left < best) {
                            tightest = Some((limit, left));
                        }
                    }
                    if directory == top || !directory.pop() {
                        break;
                    }
                }
            }
        }
        tightest
    }

    #[cfg(target_os = "linux")]
    struct CgroupMount {
        root: PathBuf,
        point: PathBuf,
        v2: bool,
        memory: bool,
    }

    #[cfg(target_os = "linux")]
    impl CgroupMount {
        fn parse(line: &str) -> Option<Self> {
            let (mount, filesystem) = line.split_once(" - ")?;
            let mut mount = mount.split(' ').skip(3);
            let (root, point) = (mount.next()?, mount.next()?);
            let mut filesystem = filesystem.split(' ');
            let v2 = match filesystem.next()? {
                "cgroup2" => true,
                "cgroup" => false,
                _ => return None,
            };
            let options = filesystem.nth(1)?;
            Some(Self {
                root: unescape(root),
                point: unescape(point),
                v2,
                memory: options.split(',').any(|option| option == "memory"),
            })
        }
    }

    #[cfg(target_os = "linux")]
    fn unescape(field: &str) -> PathBuf {
        use std::os::unix::ffi::OsStringExt;
        let bytes = field.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            let code = bytes
                .get(at + 1..at + 4)
                .filter(|digits| byte == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)))
                .and_then(|digits| {
                    digits.iter().try_fold(0u8, |code, digit| {
                        code.checked_mul(8)?.checked_add(digit - b'0')
                    })
                });
            if let Some(code) = code {
                out.push(code);
                at += 4;
            } else {
                out.push(byte);
                at += 1;
            }
        }
        PathBuf::from(std::ffi::OsString::from_vec(out))
    }

    #[cfg(not(target_os = "linux"))]
    fn memory(resources: &mut Resources) {
        // SAFETY: plain queries.
        let (pages, page) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        let total = (pages.max(0) as u64).saturating_mul(page.max(0) as u64);
        resources.total_memory_bytes = total;
        resources.available_memory_bytes = total / 2;
        resources.memory_limit = "half of installed memory".to_string();
    }

    pub fn process_cpu_time() -> Option<std::time::Duration> {
        // SAFETY: `rusage` is plain integers, valid all zero, and filled by
        // the call.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is valid for the call.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) } != 0 {
            return None;
        }
        let time = |value: libc::timeval| {
            std::time::Duration::from_secs(value.tv_sec.max(0) as u64)
                + std::time::Duration::from_micros(value.tv_usec.max(0) as u64)
        };
        Some(time(usage.ru_utime) + time(usage.ru_stime))
    }

    #[derive(Debug)]
    pub struct ThreadClock(libc::clockid_t);

    impl ThreadClock {
        #[cfg(target_os = "linux")]
        pub fn current() -> Option<Self> {
            let mut clock: libc::clockid_t = 0;
            // SAFETY: the calling thread exists; `clock` is valid for the call.
            let found =
                unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &raw mut clock) };
            (found == 0).then_some(Self(clock))
        }

        #[cfg(not(target_os = "linux"))]
        pub fn current() -> Option<Self> {
            None
        }

        pub fn cpu_time(&self) -> Option<std::time::Duration> {
            let mut time = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: a clock id from `pthread_getcpuclockid` and a valid
            // out-pointer.
            (unsafe { libc::clock_gettime(self.0, &raw mut time) } == 0).then(|| {
                std::time::Duration::new(time.tv_sec.max(0) as u64, time.tv_nsec.max(0) as u32)
            })
        }
    }

    #[cfg(target_os = "linux")]
    pub fn resident_bytes() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
        // SAFETY: a plain query.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages.saturating_mul(page.max(0) as u64))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn resident_bytes() -> Option<u64> {
        None
    }

    #[cfg_attr(
        target_os = "macos",
        expect(
            clippy::cast_lossless,
            reason = "macOS counts free blocks in a u32, Linux in a u64"
        )
    )]
    pub(super) fn free_disk(path: &Path) -> Option<u64> {
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `statvfs` is a plain C struct of integers, for which an
        // all-zero bit pattern is a valid value; `statvfs` overwrites it.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` is NUL-terminated and `stat` valid for the call.
        (unsafe { libc::statvfs(path.as_ptr(), &raw mut stat) } == 0)
            .then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }

    pub(super) fn same_volume(left: &Path, right: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(left), std::fs::metadata(right)) {
            (Ok(left), Ok(right)) => left.dev() == right.dev(),
            _ => true,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn lower_this_thread() {
        // SAFETY: gettid and setpriority read no memory. Failure leaves the
        // niceness the thread started with.
        unsafe {
            let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::setpriority(libc::PRIO_PROCESS, thread, 10);
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn lower_this_thread() {}

    pub fn yield_to_interactive_programs() {
        // SAFETY: setpriority reads no memory. Failure leaves the niceness
        // the process started with.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_finds_cpus_memory_and_disk() {
        let resources = Resources::probe();
        assert!(resources.total_memory_bytes > 0, "{resources:?}");
        let missing = std::env::temp_dir().join("fast-geocode-no-such-directory/below");
        assert!(free_disk(&missing).is_some_and(|free| free > 0));
        assert!(same_volume(&missing, &std::env::temp_dir()));
        assert!(process_cpu_time().is_some());
        #[cfg(target_os = "linux")]
        {
            let clock = ThreadClock::current().expect("thread clock");
            let before = clock.cpu_time().expect("thread time");
            let spin = std::time::Instant::now();
            let mut spun = before;
            while spun <= before && spin.elapsed() < std::time::Duration::from_secs(10) {
                spun = clock.cpu_time().expect("thread time");
            }
            assert!(spun > before, "the thread clock moves as the thread runs");
            let read = std::thread::scope(|scope| scope.spawn(|| clock.cpu_time()).join());
            assert!(read.expect("joined").expect("thread time") >= spun);
        }
        #[cfg(target_os = "linux")]
        assert!(resident_bytes().is_some_and(|bytes| bytes > 0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_keeps_niceness_per_thread() {
        fn niceness_of(thread: libc::id_t) -> i32 {
            // SAFETY: getpriority reads no memory.
            unsafe { libc::getpriority(libc::PRIO_PROCESS, thread) }
        }
        fn this_thread() -> libc::id_t {
            // SAFETY: gettid reads no memory.
            unsafe { libc::syscall(libc::SYS_gettid) as libc::id_t }
        }
        let caller = this_thread();
        let before = niceness_of(caller);
        let lowered = std::thread::spawn(|| {
            let thread = this_thread();
            let before = niceness_of(thread);
            lower_this_thread();
            (before, niceness_of(thread))
        })
        .join()
        .expect("joined");
        assert_eq!(lowered.1, lowered.0.max(10), "{lowered:?}");
        assert_eq!(niceness_of(caller), before);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod cgroup_tests {
    use std::{collections::HashMap, path::Path};

    use super::platform::cgroup_memory_from;

    const GIB: u64 = 1 << 30;

    fn probe(groups: &str, mountinfo: &str, files: &[(&str, &str)]) -> Option<(u64, u64)> {
        let files: HashMap<&Path, &str> = files
            .iter()
            .map(|(path, text)| (Path::new(*path), *text))
            .collect();
        cgroup_memory_from(groups, mountinfo, &|path| {
            files.get(path).map(|text| (*text).to_string())
        })
    }

    #[test]
    fn v1_in_docker_reads_the_mount_that_is_the_containers_own_cgroup() {
        let found = probe(
            "12:cpu,cpuacct:/docker/abc\n4:memory:/docker/abc\n0::/docker/abc\n",
            "30 25 0:26 /docker/abc /sys/fs/cgroup/cpu,cpuacct ro,nosuid shared:9 - cgroup cgroup rw,cpu,cpuacct\n\
             31 25 0:27 /docker/abc /sys/fs/cgroup/memory ro,nosuid shared:10 - cgroup cgroup rw,memory\n",
            &[
                (
                    "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                    "2147483648\n",
                ),
                ("/sys/fs/cgroup/memory/memory.usage_in_bytes", "536870912\n"),
            ],
        );
        assert_eq!(found, Some((2 * GIB, 2 * GIB - GIB / 2)));
    }

    #[test]
    fn inactive_file_pages_count_as_free_under_the_limit() {
        let v2 = probe(
            "0::/build.scope\n",
            "467 466 0:30 / /sys/fs/cgroup ro,nosuid - cgroup2 cgroup rw\n",
            &[
                ("/sys/fs/cgroup/build.scope/memory.max", "3221225472\n"),
                ("/sys/fs/cgroup/build.scope/memory.current", "2147483648\n"),
                (
                    "/sys/fs/cgroup/build.scope/memory.stat",
                    "anon 1073741824\nfile 1073741824\nactive_file 536870912\ninactive_file 268435456\n",
                ),
            ],
        );
        assert_eq!(v2, Some((3 * GIB, GIB + GIB / 4)));
        let v1 = probe(
            "4:memory:/build\n",
            "31 25 0:27 / /sys/fs/cgroup/memory ro,nosuid shared:10 - cgroup cgroup rw,memory\n",
            &[
                (
                    "/sys/fs/cgroup/memory/build/memory.limit_in_bytes",
                    "3221225472\n",
                ),
                (
                    "/sys/fs/cgroup/memory/build/memory.usage_in_bytes",
                    "2147483648\n",
                ),
                (
                    "/sys/fs/cgroup/memory/build/memory.stat",
                    "inactive_file 1\ntotal_inactive_file 536870912\n",
                ),
            ],
        );
        assert_eq!(v1, Some((3 * GIB, GIB + GIB / 2)));
    }

    #[test]
    fn v2_with_the_host_namespace_strips_the_mount_root() {
        let found = probe(
            "0::/system.slice/docker-abc.scope\n",
            "467 466 0:30 /system.slice /sys/fs/cgroup ro,nosuid - cgroup2 cgroup rw\n",
            &[
                ("/sys/fs/cgroup/memory.max", "max\n"),
                ("/sys/fs/cgroup/docker-abc.scope/memory.max", "2147483648\n"),
                (
                    "/sys/fs/cgroup/docker-abc.scope/memory.current",
                    "1073741824\n",
                ),
            ],
        );
        assert_eq!(found, Some((2 * GIB, GIB)));
    }

    #[test]
    fn v2_with_the_host_namespace_and_the_whole_tree_mounted() {
        let found = probe(
            "0::/system.slice/docker-abc.scope\n",
            "467 466 0:30 / /sys/fs/cgroup ro,nosuid - cgroup2 cgroup rw\n",
            &[
                ("/sys/fs/cgroup/system.slice/memory.max", "max\n"),
                (
                    "/sys/fs/cgroup/system.slice/docker-abc.scope/memory.max",
                    "2147483648\n",
                ),
                (
                    "/sys/fs/cgroup/system.slice/docker-abc.scope/memory.current",
                    "1073741824\n",
                ),
            ],
        );
        assert_eq!(found, Some((2 * GIB, GIB)));
    }

    #[test]
    fn v2_with_a_private_namespace() {
        let found = probe(
            "0::/\n",
            "467 466 0:30 / /sys/fs/cgroup ro,nosuid - cgroup2 cgroup rw\n",
            &[
                ("/sys/fs/cgroup/memory.max", "2147483648\n"),
                ("/sys/fs/cgroup/memory.current", "1073741824\n"),
            ],
        );
        assert_eq!(found, Some((2 * GIB, GIB)));
    }

    #[test]
    fn no_limit_is_none() {
        assert_eq!(
            probe(
                "0::/user.slice\n",
                "35 25 0:30 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n",
                &[
                    ("/sys/fs/cgroup/user.slice/memory.max", "max\n"),
                    ("/sys/fs/cgroup/user.slice/memory.current", "1073741824\n"),
                ],
            ),
            None,
        );
        assert_eq!(
            probe(
                "4:memory:/user.slice\n",
                "31 25 0:27 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory\n",
                &[
                    (
                        "/sys/fs/cgroup/memory/user.slice/memory.limit_in_bytes",
                        "9223372036854771712\n",
                    ),
                    (
                        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                        "9223372036854771712\n",
                    ),
                ],
            ),
            None,
        );
        assert_eq!(probe("0::/\n", "", &[]), None);
    }

    #[test]
    fn the_tightest_limit_up_the_tree_wins() {
        let found = probe(
            "0::/a/b\n",
            "35 25 0:30 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n",
            &[
                ("/sys/fs/cgroup/a/memory.max", "4294967296\n"),
                ("/sys/fs/cgroup/a/memory.current", "3221225472\n"),
                ("/sys/fs/cgroup/a/b/memory.max", "2147483648\n"),
                ("/sys/fs/cgroup/a/b/memory.current", "536870912\n"),
            ],
        );
        assert_eq!(found, Some((4 * GIB, GIB)));
        let found = probe(
            "4:memory:/a/b\n",
            "31 25 0:27 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory\n",
            &[
                (
                    "/sys/fs/cgroup/memory/a/memory.limit_in_bytes",
                    "1073741824\n",
                ),
                (
                    "/sys/fs/cgroup/memory/a/b/memory.limit_in_bytes",
                    "9223372036854771712\n",
                ),
            ],
        );
        assert_eq!(found, Some((GIB, GIB)));
    }

    #[test]
    fn a_root_outside_the_namespace_reads_the_mounts_own_folder() {
        let found = probe(
            "0::/\n",
            "467 466 0:30 /.. /sys/fs/cgroup rw - cgroup2 cgroup rw\n",
            &[("/sys/fs/cgroup/memory.max", "2147483648\n")],
        );
        assert_eq!(found, Some((2 * GIB, 2 * GIB)));
        let found = probe(
            "4:memory:/\n3:cpu:/\n0::/\n",
            "31 25 0:27 /.. /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory\n\
             30 25 0:26 / /sys/fs/cgroup/cpu rw - cgroup cgroup rw,cpu\n\
             29 25 0:25 / /sys/fs/cgroup/unified rw - cgroup2 cgroup2 rw\n",
            &[(
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                "1073741824\n",
            )],
        );
        assert_eq!(found, Some((GIB, GIB)));
    }

    #[test]
    fn a_path_climbing_out_of_the_mount_is_not_followed() {
        let found = probe(
            "0::/../other\n",
            "467 466 0:30 / /sys/fs/cgroup rw - cgroup2 cgroup rw\n",
            &[
                ("/sys/fs/cgroup/../other/memory.max", "1073741824\n"),
                ("/sys/fs/cgroup/memory.max", "2147483648\n"),
            ],
        );
        assert_eq!(found, Some((2 * GIB, 2 * GIB)));
    }

    #[test]
    fn mountinfo_escapes_are_read() {
        let found = probe(
            "0::/\n",
            "467 466 0:30 / /mnt/my\\040cgroup rw - cgroup2 cgroup rw\n",
            &[("/mnt/my cgroup/memory.max", "2147483648\n")],
        );
        assert_eq!(found, Some((2 * GIB, 2 * GIB)));
    }
}
