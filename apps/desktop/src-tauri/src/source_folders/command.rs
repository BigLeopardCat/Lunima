use lunima_local::{Result, chat::Rejected};
use std::path::Path;

pub(super) fn run(
    root: &Path,
    script: &str,
    keep_running: impl FnMut() -> Result<bool>,
) -> Result<String> {
    #[cfg(windows)]
    {
        windows::run(
            root,
            script,
            keep_running,
            std::time::Duration::from_secs(120),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (root, script, keep_running);
        Err(Rejected("本地命令需要 Windows PowerShell。".into()).into())
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{
        ffi::{OsStr, OsString},
        fs::File,
        io::{self, PipeReader, PipeWriter, Read},
        mem::{size_of, size_of_val},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::PathBuf,
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Pipes::PeekNamedPipe,
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
                InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    };

    fn checked(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn powershell() -> io::Result<PathBuf> {
        let mut buf = [0u16; 32768];
        let count = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if count == 0 || count >= buf.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(PathBuf::from(OsString::from_wide(&buf[..count]))
            .join(r"WindowsPowerShell\v1.0\powershell.exe"))
    }

    fn job() -> io::Result<OwnedHandle> {
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        checked(unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })?;
        Ok(handle)
    }

    fn inheritable(handle: &impl AsHandle) -> io::Result<OwnedHandle> {
        let mut duplicate = null_mut();
        unsafe {
            let current = GetCurrentProcess();
            checked(DuplicateHandle(
                current,
                handle.as_handle().as_raw_handle(),
                current,
                &mut duplicate,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            ))?;
            Ok(OwnedHandle::from_raw_handle(duplicate))
        }
    }

    fn terminate_tree(job: &OwnedHandle) -> Result<()> {
        checked(unsafe { TerminateJobObject(job.as_raw_handle(), 1) })?;
        let start = Instant::now();
        loop {
            let mut stats = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            checked(unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut stats).cast(),
                    size_of_val(&stats) as u32,
                    null_mut(),
                )
            })?;
            if stats.ActiveProcesses == 0 {
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(5) {
                return Err("无法核实本地命令的所有进程均已终止。".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // The aligned backing allocation and attribute values live through CreateProcessW.
    struct Attributes(Vec<usize>);

    impl Attributes {
        fn new() -> io::Result<Self> {
            let mut bytes = 0;
            unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            checked(unsafe {
                InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
            })?;
            Ok(Self(storage))
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
        }
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    fn working_directory(root: &Path) -> Result<Vec<u16>> {
        // The grant stores canonical verbatim paths. PowerShell 5.1 exposes these as
        // provider-qualified locations, which cannot be passed to ordinary .NET file APIs.
        let Some(path) = root.to_str().and_then(|path| path.strip_prefix(r"\\?\")) else {
            return Ok(wide(root.as_os_str()));
        };
        let path = if let Some(network_path) = path.strip_prefix(r"UNC\") {
            PathBuf::from(format!(r"\\{network_path}"))
        } else {
            PathBuf::from(path)
        };
        if !path.is_absolute() || path.canonicalize()? != root {
            return Err("Windows PowerShell 无法使用此工作目录。".into());
        }
        Ok(wide(path.as_os_str()))
    }

    fn launch(
        root: &Path,
        script: &str,
        job: &OwnedHandle,
        out: PipeWriter,
        err: PipeWriter,
    ) -> Result<OwnedHandle> {
        let exe = wide(powershell()?.as_os_str());
        let cwd = working_directory(root)?;
        // Parse the approved script independently so leading "using" and "param" directives
        // remain valid. Only base64, never the script's quoting, enters the command line.
        let encoded = STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let mut args = wide(OsStr::new(&format!(
            "powershell.exe -NoLogo -NoProfile -NonInteractive -OutputFormat Text -Command \"\
             [Console]::OutputEncoding = $OutputEncoding = [Text.UTF8Encoding]::new($false); \
             & ([ScriptBlock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{encoded}'))))\""
        )));
        let stdin = inheritable(&File::open(r"\\.\NUL")?)?;
        let stdout = inheritable(&out)?;
        let stderr = inheritable(&err)?;
        let stdio = [
            stdin.as_raw_handle(),
            stdout.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        let jobs = [job.as_raw_handle()];
        let mut attributes = Attributes::new()?;
        let list = attributes.0.as_mut_ptr().cast();
        // Assign the job atomically. Even a host crash during launch cannot leave a running
        // child outside the job. Only the three standard handles may enter the new process.
        for (key, handles) in [
            (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, stdio.as_slice()),
            (PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_slice()),
        ] {
            checked(unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    key as usize,
                    handles.as_ptr().cast(),
                    size_of_val(handles),
                    null_mut(),
                    null(),
                )
            })?;
        }
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            info.StartupInfo.hStdInput,
            info.StartupInfo.hStdOutput,
            info.StartupInfo.hStdError,
        ] = stdio;
        info.lpAttributeList = list;
        let mut process = PROCESS_INFORMATION::default();
        unsafe {
            checked(CreateProcessW(
                exe.as_ptr(),
                args.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd.as_ptr(),
                &info.StartupInfo,
                &mut process,
            ))?;
            drop(OwnedHandle::from_raw_handle(process.hThread));
            Ok(OwnedHandle::from_raw_handle(process.hProcess))
        }
    }

    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        truncated: bool,
    }

    impl Output {
        // Read only available bytes. A descendant with a copy of the write handle cannot
        // keep this thread blocked on EOF. Each poll does bounded work even for a noisy tool.
        fn drain(&mut self, pipe: &mut PipeReader) -> io::Result<bool> {
            let mut available = 0;
            if let Err(e) = checked(unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            }) {
                return if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                    Ok(false)
                } else {
                    Err(e)
                };
            }
            let mut buf = [0u8; 8192];
            let count = (available as usize).min(buf.len());
            if count == 0 {
                return Ok(false);
            }
            let read = pipe.read(&mut buf[..count])?;
            let keep = read.min(buf.len() - self.bytes.len());
            self.bytes.extend_from_slice(&buf[..keep]);
            self.truncated |= keep != read;
            Ok(read != 0)
        }

        fn text(&self) -> (String, bool) {
            // Budget each stream in JSON characters, including the expansion of control
            // characters. Leave space for the status fields in the planner's 4000-char limit.
            let decoded = String::from_utf8_lossy(&self.bytes);
            let mut remaining = 1900;
            for (index, ch) in decoded.char_indices() {
                let cost = match ch {
                    '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
                    '\0'..='\u{1f}' => 6,
                    _ => 1,
                };
                if cost > remaining {
                    return (decoded[..index].to_owned(), true);
                }
                remaining -= cost;
            }
            (decoded.into_owned(), self.truncated)
        }
    }

    pub(super) fn run(
        root: &Path,
        script: &str,
        mut keep_running: impl FnMut() -> Result<bool>,
        timeout: Duration,
    ) -> Result<String> {
        fn before_launch(error: impl std::fmt::Display) -> Rejected {
            Rejected(format!("本地命令未启动：{error}"))
        }
        let job = job().map_err(before_launch)?;
        let (mut stdout, out) = io::pipe().map_err(before_launch)?;
        let (mut stderr, err) = io::pipe().map_err(before_launch)?;
        if !keep_running().map_err(before_launch)? {
            return Err(before_launch("任务已取消或授权已撤销。").into());
        }
        let start = Instant::now();
        let process = launch(root, script, &job, out, err).map_err(before_launch)?;
        let mut output = Output::default();
        let mut errors = Output::default();
        let mut last_check = start;
        let exit_code = loop {
            let drained = output.drain(&mut stdout)? | errors.drain(&mut stderr)?;
            if start.elapsed() >= timeout {
                terminate_tree(&job)?;
                break None;
            }
            if last_check.elapsed() >= Duration::from_millis(75) {
                if !keep_running()? {
                    return Err("本地命令已取消或授权已撤销，已终止进程树。".into());
                }
                last_check = Instant::now();
            }
            match unsafe {
                WaitForSingleObject(process.as_raw_handle(), if drained { 0 } else { 15 })
            } {
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    checked(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
                    break Some(code);
                }
                WAIT_TIMEOUT => continue,
                _ => return Err(io::Error::last_os_error().into()),
            }
        };
        drop(job);
        // Only the prefix fits in the receipt. Once full, one extra read detects truncation.
        while !output.truncated && output.drain(&mut stdout)? {}
        while !errors.truncated && errors.drain(&mut stderr)? {}
        let (stdout, stdout_truncated) = output.text();
        let (stderr, stderr_truncated) = errors.text();
        Ok(serde_json::json!({
            "exit_code": exit_code, "timed_out": exit_code.is_none(), "stdout": stdout, "stderr": stderr,
            "stdout_truncated": stdout_truncated, "stderr_truncated": stderr_truncated,
        }).to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::Value;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

        const SLEEPING_TREE: &str = r#"
$child = Start-Process "$PSHOME\powershell.exe" -NoNewWindow -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 60' -PassThru
[IO.File]::WriteAllText((Join-Path (Get-Location) 'child.tmp'), [string]$child.Id)
[IO.File]::Move((Join-Path (Get-Location) 'child.tmp'), (Join-Path (Get-Location) 'child.pid'))
Start-Sleep -Seconds 60"#;

        fn marked_child(root: &Path) -> Result<Option<OwnedHandle>> {
            let path = root.join("child.pid");
            if !path.exists() {
                return Ok(None);
            }
            let Ok(pid) = std::fs::read_to_string(path)?.parse::<u32>() else {
                return Ok(None);
            };
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            Ok(Some(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }

        #[test]
        fn errors_before_process_creation_are_definite_rejections() -> Result<()> {
            let root = tempfile::tempdir()?;
            let script = "Set-Content 'started.txt' 'started'";
            let revoked = super::super::run(root.path(), script, || Ok(false)).unwrap_err();
            assert!(revoked.is::<Rejected>());
            let missing =
                super::super::run(&root.path().join("missing"), script, || Ok(true)).unwrap_err();
            assert!(missing.is::<Rejected>());
            assert!(!root.path().join("started.txt").exists());
            Ok(())
        }

        #[test]
        fn exact_script_runs_in_granted_directory_with_utf8_and_native_exit_code() -> Result<()> {
            let temp = tempfile::Builder::new().prefix("命令 测试").tempdir()?;
            let root = temp.path().canonicalize()?;
            let script = r#"using namespace System.IO
param([string]$body = '语句')
[File]::WriteAllText((Join-Path (Get-Location) "file 'with quotes'.txt"), $body)
Write-Output "标准输出"
Write-Error "标准错误"
& "$env:SystemRoot\System32\cmd.exe" /d /c exit 7
exit $LASTEXITCODE"#;
            let result: Value =
                serde_json::from_str(&super::super::run(&root, script, || Ok(true))?)?;
            assert_eq!(
                std::fs::read_to_string(root.join("file 'with quotes'.txt"))?,
                "语句"
            );
            assert_eq!(result["exit_code"], 7);
            assert_eq!(result["stdout"].as_str().unwrap().trim(), "标准输出");
            let stderr = result["stderr"].as_str().unwrap();
            assert!(
                stderr.contains("标准错误") && !stderr.contains("#< CLIXML"),
                "{stderr}"
            );
            assert_eq!(result["stdout_truncated"], false);
            assert_eq!(result["stderr_truncated"], false);
            assert_eq!(result["timed_out"], false);
            Ok(())
        }

        #[test]
        fn noisy_process_drains_both_pipes_and_returns_complete_bounded_json() -> Result<()> {
            let root = tempfile::tempdir()?;
            let script = r#"[Console]::Out.Write(([string][char]1 + '文') * 50000)
[Console]::Error.Write(('\"' + [char]9) * 50000)"#;
            let result = super::super::run(root.path(), script, || Ok(true))?;
            assert!(result.chars().count() <= 4000);
            let result: Value = serde_json::from_str(&result)?;
            assert_eq!(result["exit_code"], 0);
            assert!(result["stdout"].as_str().unwrap().starts_with("\u{1}文"));
            assert!(result["stderr"].as_str().unwrap().starts_with("\\\"\t"));
            assert_eq!(result["stdout_truncated"], true);
            assert_eq!(result["stderr_truncated"], true);
            Ok(())
        }

        #[test]
        fn timeout_returns_partial_output_and_cancellation_kills_descendant() -> Result<()> {
            let root = tempfile::tempdir()?;
            let receipt = run(
                root.path(),
                "'before timeout'\nStart-Sleep -Seconds 60",
                || Ok(true),
                Duration::from_secs(10),
            )?;
            let receipt: Value = serde_json::from_str(&receipt)?;
            assert!(receipt["exit_code"].is_null());
            assert_eq!(receipt["timed_out"], true);
            assert_eq!(receipt["stdout"].as_str().unwrap().trim(), "before timeout");

            let mut child = None;
            let result = run(
                root.path(),
                SLEEPING_TREE,
                || {
                    child = marked_child(root.path())?;
                    Ok(child.is_none())
                },
                Duration::from_secs(20),
            );
            assert!(result.unwrap_err().to_string().contains("撤销"));
            assert_eq!(
                unsafe { WaitForSingleObject(child.unwrap().as_raw_handle(), 5000) },
                WAIT_OBJECT_0
            );
            Ok(())
        }

        #[test]
        #[ignore = "helper process for the host crash test"]
        fn child_host() -> Result<()> {
            let Some(root) = std::env::var_os("LUNIMA_TEST_COMMAND_ROOT") else {
                return Ok(());
            };
            super::super::run(Path::new(&root), SLEEPING_TREE, || Ok(true))?;
            Ok(())
        }

        #[test]
        fn killing_the_command_host_closes_the_job_and_kills_descendants() -> Result<()> {
            let root = tempfile::tempdir()?;
            let mut host = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "source_folders::command::windows::tests::child_host",
                ])
                .env("LUNIMA_TEST_COMMAND_ROOT", root.path())
                .spawn()?;
            let start = Instant::now();
            let child = loop {
                if let Some(handle) = marked_child(root.path())? {
                    break Some(handle);
                }
                if host.try_wait()?.is_some() || start.elapsed() > Duration::from_secs(20) {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            };
            host.kill()?;
            host.wait()?;
            let child = child.ok_or("helper did not launch a descendant")?;
            assert_eq!(
                unsafe { WaitForSingleObject(child.as_raw_handle(), 5000) },
                WAIT_OBJECT_0
            );
            Ok(())
        }
    }
}
