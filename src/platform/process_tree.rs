//! Windows 进程树管理：先尝试优雅退出，超时后结束整棵进程树，避免残留 Python 子进程。

use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && exit_code == STILL_ACTIVE as u32
}

#[cfg(not(windows))]
pub fn is_process_alive(_pid: u32) -> bool {
    false
}

/// 枚举进程树中的所有后代 PID，按子进程优先顺序返回，便于自底向上清理。
#[cfg(windows)]
pub fn collect_process_tree(root_pid: u32) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return vec![root_pid];
    }

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            children_map
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snap);
    }

    let mut order = Vec::new();
    let mut visited = HashSet::new();
    fn dfs(
        pid: u32,
        map: &HashMap<u32, Vec<u32>>,
        visited: &mut HashSet<u32>,
        out: &mut Vec<u32>,
    ) {
        if !visited.insert(pid) {
            return;
        }
        if let Some(kids) = map.get(&pid) {
            for &kid in kids {
                dfs(kid, map, visited, out);
            }
        }
        out.push(pid);
    }
    dfs(root_pid, &children_map, &mut visited, &mut order);
    order
}

#[cfg(not(windows))]
pub fn collect_process_tree(root_pid: u32) -> Vec<u32> {
    vec![root_pid]
}

#[cfg(windows)]
fn terminate_single_pid(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };

    let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return;
    }
    unsafe {
        TerminateProcess(handle, 1);
        WaitForSingleObject(handle, 3000);
        CloseHandle(handle);
    }
}

/// 停止指定 PID 及其整棵子进程树：先发 Ctrl+Break 尝试优雅退出，超时后强制终止。
#[cfg(windows)]
pub fn stop_process_tree(root_pid: u32, graceful_wait: Duration) -> Result<(), String> {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};

    if !is_process_alive(root_pid) {
        return Ok(());
    }

    // 尝试向独立进程组发送 CTRL_BREAK_EVENT 触发优雅退出。
    unsafe {
        GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, root_pid);
    }

    let deadline = Instant::now() + graceful_wait;
    while Instant::now() < deadline {
        if !is_process_alive(root_pid) {
            // 主进程已退出，再清理可能残留的子进程。
            for pid in collect_process_tree(root_pid) {
                if is_process_alive(pid) {
                    terminate_single_pid(pid);
                }
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    // 超时后自底向上强制结束进程树。
    let pids = collect_process_tree(root_pid);
    for pid in pids {
        if is_process_alive(pid) {
            terminate_single_pid(pid);
        }
    }

    // 再次确认：若仍有残留则调用 taskkill /T /F。
    if is_process_alive(root_pid) {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &root_pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    let final_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < final_deadline {
        if !is_process_alive(root_pid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    Err(format!("进程 PID {root_pid} 在超时后仍未退出"))
}

#[cfg(not(windows))]
pub fn stop_process_tree(_root_pid: u32, _graceful_wait: Duration) -> Result<(), String> {
    Ok(())
}

/// 查找正在监听指定 TCP 端口的进程 PID，用于停止外部手动拉起的 Basalt。
#[cfg(windows)]
pub fn find_pid_listening_on_port(port: u16) -> Option<u32> {
    use std::os::windows::process::CommandExt;

    let output = Command::new("netstat")
        .args(["-ano", "-p", "TCP"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let needle = format!(":{port} ");
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.contains(&needle) || !trimmed.to_ascii_uppercase().contains("LISTENING") {
            continue;
        }
        if let Some(pid_str) = trimmed.split_whitespace().last()
            && let Ok(pid) = pid_str.parse::<u32>()
            && pid > 0
        {
            return Some(pid);
        }
    }
    None
}

#[cfg(not(windows))]
pub fn find_pid_listening_on_port(_port: u16) -> Option<u32> {
    None
}
