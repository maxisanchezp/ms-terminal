//! Asks the OS which agent runs in a terminal. Any error means none.

use crate::Agent;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use unix::foreground_agent;
#[cfg(windows)]
pub(super) use windows::descendant_agent;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use super::Agent;
    use crate::agent::{WALK_CAP, identify};

    /// The group leader's agent, else that of any other member of the group.
    pub(in crate::pty) fn foreground_agent(
        group: libc::pid_t,
        shell: libc::pid_t,
    ) -> Option<Agent> {
        let agent = |pid| identify(&arguments(pid)?);
        agent(group).or_else(|| {
            members(group, shell)
                .into_iter()
                .filter(|&pid| pid != group)
                .find_map(agent)
        })
    }

    #[cfg(target_os = "linux")]
    fn arguments(pid: libc::pid_t) -> Option<Vec<String>> {
        let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let line = line.strip_suffix(&[0]).unwrap_or(&line);
        Some(
            line.split(|&byte| byte == 0)
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect(),
        )
    }

    /// The group's processes among the shell and its descendants.
    #[cfg(target_os = "linux")]
    fn members(group: libc::pid_t, shell: libc::pid_t) -> Vec<libc::pid_t> {
        let mut queue = vec![shell];
        let mut next = 0;
        while let Some(&pid) = queue.get(next) {
            next += 1;
            // Children are listed under the thread that started them.
            let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
                continue;
            };
            for task in tasks.flatten() {
                let Ok(children) = std::fs::read_to_string(task.path().join("children")) else {
                    continue;
                };
                let room = WALK_CAP.saturating_sub(queue.len());
                queue.extend(
                    children
                        .split_ascii_whitespace()
                        .filter_map(|child| child.parse::<libc::pid_t>().ok())
                        .take(room),
                );
            }
        }
        // SAFETY: getpgid takes any pid and only reports.
        queue.retain(|&pid| unsafe { libc::getpgid(pid) } == group);
        queue
    }

    #[cfg(target_os = "macos")]
    fn arguments(pid: libc::pid_t) -> Option<Vec<String>> {
        let mut limit: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
        // SAFETY: the name has two entries and `size` is that of `limit`.
        let read = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                2,
                (&raw mut limit).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            return None;
        }
        // Zeroed pages the kernel does not write to are never committed.
        let mut buffer = vec![0u8; usize::try_from(limit).ok()?];
        let mut size = buffer.len();
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: the name has three entries and `size` is that of `buffer`.
        let read = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            return None;
        }
        crate::agent::parse_procargs(buffer.get(..size)?)
    }

    #[cfg(target_os = "macos")]
    fn members(group: libc::pid_t, _shell: libc::pid_t) -> Vec<libc::pid_t> {
        let mut pids: [libc::pid_t; WALK_CAP] = [0; WALK_CAP];
        let size = std::mem::size_of_val(&pids) as libc::c_int;
        // SAFETY: the buffer is writable for `size` bytes.
        let listed = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), size) };
        // The unused tail stays zero, whether this counts pids or bytes.
        let listed = usize::try_from(listed).unwrap_or(0).min(pids.len());
        pids[..listed]
            .iter()
            .copied()
            .filter(|&pid| pid > 0)
            .collect()
    }
}

#[cfg(windows)]
mod windows {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree, UNICODE_STRING,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    use super::Agent;
    use crate::agent::{Process, nearest_agent, process_agent};

    /// How long one snapshot serves every tab.
    const SNAPSHOT_LIFE: Duration = Duration::from_millis(400);

    /// The agent nearest to the shell among it and its descendants.
    pub(in crate::pty) fn descendant_agent(shell: u32) -> Option<Agent> {
        nearest_agent(&processes()?, shell, created, |process| {
            process_agent(&process.name, || arguments(process.pid))
        })
    }

    fn processes() -> Option<Arc<Vec<Process>>> {
        static CACHE: Mutex<Option<(Instant, Arc<Vec<Process>>)>> = Mutex::new(None);
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((taken, processes)) = cache.as_ref()
            && taken.elapsed() < SNAPSHOT_LIFE
        {
            return Some(processes.clone());
        }
        let processes = Arc::new(snapshot()?);
        *cache = Some((Instant::now(), processes.clone()));
        Some(processes)
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: only valid handles are wrapped, and only once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn snapshot() -> Option<Vec<Process>> {
        // SAFETY: takes no pointers.
        let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let handle = Handle(handle);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut processes = Vec::new();
        // SAFETY: the snapshot is open and `entry` is writable with its size set.
        let mut more = unsafe { Process32FirstW(handle.0, &mut entry) };
        while more != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            processes.push(Process {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..end]),
            });
            // SAFETY: as above.
            more = unsafe { Process32NextW(handle.0, &mut entry) };
        }
        Some(processes)
    }

    fn open(pid: u32) -> Option<Handle> {
        // SAFETY: takes no pointers.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        (!handle.is_null()).then(|| Handle(handle))
    }

    fn created(pid: u32) -> Option<u64> {
        let handle = open(pid)?;
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: the handle may query and all four outputs are writable.
        if unsafe { GetProcessTimes(handle.0, created, exited, kernel, user) } == 0 {
            return None;
        }
        Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
    }

    fn arguments(pid: u32) -> Option<Vec<String>> {
        split_command_line(&command_line(pid)?)
    }

    /// The process's command line, NUL terminated.
    fn command_line(pid: u32) -> Option<Vec<u16>> {
        let handle = open(pid)?;
        let mut length = 0u32;
        // SAFETY: with no buffer this only reports the length needed.
        unsafe {
            NtQueryInformationProcess(
                handle.0,
                ProcessCommandLineInformation,
                std::ptr::null_mut(),
                0,
                &mut length,
            )
        };
        if (length as usize) < std::mem::size_of::<UNICODE_STRING>() {
            return None;
        }
        // Words, so the string header at the start is aligned.
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `length` bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                handle.0,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        };
        if status < 0 {
            return None;
        }
        // SAFETY: on success the buffer starts with a UNICODE_STRING.
        let text = unsafe { &*buffer.as_ptr().cast::<UNICODE_STRING>() };
        if text.Buffer.is_null() || text.Length == 0 {
            return None;
        }
        // SAFETY: `Buffer` points into `buffer` and holds `Length` bytes.
        let units =
            unsafe { std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2) };
        Some(units.iter().copied().chain([0]).collect())
    }

    fn split_command_line(line: &[u16]) -> Option<Vec<String>> {
        let mut count = 0i32;
        // SAFETY: `line` is NUL terminated and `count` is writable.
        let list = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
        if list.is_null() {
            return None;
        }
        let args = (0..usize::try_from(count).unwrap_or(0))
            .map(|index| {
                // SAFETY: the list holds `count` NUL terminated strings.
                unsafe {
                    let arg = *list.add(index);
                    let length = (0..).take_while(|&at| *arg.add(at) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(arg, length))
                }
            })
            .collect();
        // SAFETY: CommandLineToArgvW allocates the list as one block.
        unsafe { LocalFree(list.cast()) };
        Some(args)
    }
}
