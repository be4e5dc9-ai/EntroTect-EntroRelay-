use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::mpsc,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::{
    JobObjects::IsProcessInJob,
    Pipes::GetNamedPipeClientProcessId,
    Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
};

struct Job(OwnedHandle);
impl Job {
    fn new() -> io::Result<Self> {
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle))
        }
    }
    fn assign(&self, child: &Child) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn terminate(&self) -> io::Result<()> {
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn owns_pipe_client(&self, pipe: &NamedPipeServer) -> io::Result<bool> {
        unsafe {
            let mut pid = 0;
            if GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) == 0 {
                return Err(io::Error::last_os_error());
            }
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                return Ok(false);
            }
            let process = OwnedHandle::from_raw_handle(raw);
            let mut member = 0;
            if IsProcessInJob(process.as_raw_handle(), self.0.as_raw_handle(), &mut member) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(member != 0)
        }
    }
}

type Notify = Arc<dyn Fn(Value) + Send + Sync>;

// DeepSeek's desktop plugin receives session controls independently of SDK stdin.
// Replies use its existing JSON-RPC stdout and the same pending-request IDs.
async fn run_control_pipe(
    mut pipe: NamedPipeServer,
    job: Arc<Job>,
    mut frames: mpsc::Receiver<Value>,
) -> io::Result<()> {
    loop {
        pipe.connect().await?;
        if job.owns_pipe_client(&pipe)? {
            break;
        }
        pipe.disconnect()?;
    }
    let mut byte = [0; 1];
    loop {
        tokio::select! {
            read = pipe.read(&mut byte) => {
                read?;
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "DeepSeek 命令通道已断开"));
            }
            next = frames.recv() => {
                let Some(frame) = next else { return Ok(()) };
                let mut line = serde_json::to_vec(&frame)?;
                line.push(b'\n');
                pipe.write_all(&line).await?;
            }
        }
    }
}

struct Process {
    input: Mutex<Option<ChildStdin>>,
    job: Arc<Job>,
    control: Option<mpsc::Sender<Value>>,
    exited: Mutex<bool>,
    exit: Condvar,
}
impl Process {
    fn wait(&self, timeout: Duration) -> bool {
        *self
            .exit
            .wait_timeout_while(self.exited.lock().unwrap(), timeout, |exited| !*exited)
            .unwrap()
            .0
    }
    fn close(&self) -> io::Result<()> {
        // A child which stopped reading stdin must not block the close deadline.
        if let Ok(mut input) = self.input.try_lock() {
            input.take();
        }
        if !self.wait(Duration::from_millis(2200)) {
            self.job.terminate()?;
            if !self.wait(Duration::from_secs(5)) {
                return Err(io::Error::other("尚未确认执行器退出，暂不能切换"));
            }
        }
        Ok(())
    }
    fn write(&self, frame: &Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(frame)?;
        line.push(b'\n');
        let mut input = self.input.lock().unwrap();
        input
            .as_mut()
            .ok_or_else(|| io::Error::other("执行器连接已关闭"))?
            .write_all(&line)
    }
}

#[derive(Default)]
struct Registry {
    closed: bool,
    processes: HashMap<String, Arc<Process>>,
}
#[derive(Clone, Default)]
pub struct RuntimeHost(Arc<Mutex<Registry>>);

impl RuntimeHost {
    /// Cumulative counters for the owned process tree, without reading command lines.
    pub(crate) fn job_counters(&self, token: &str) -> Option<Value> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAndIoAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION,
        };
        let job = self.0.lock().ok()?.processes.get(token)?.job.clone();
        let mut stats = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
        // The Arc keeps the handle alive and the output buffer matches the info class.
        let ok = unsafe {
            QueryInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectBasicAndIoAccountingInformation,
                std::ptr::addr_of_mut!(stats).cast(),
                std::mem::size_of_val(&stats) as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then(|| json!({
            "cpuMs": (stats.BasicInfo.TotalUserTime + stats.BasicInfo.TotalKernelTime) / 10_000,
            "processes": stats.BasicInfo.ActiveProcesses,
            "readBytes": stats.IoInfo.ReadTransferCount,
            "writtenBytes": stats.IoInfo.WriteTransferCount,
        }))
    }

    pub fn dispatch(&self, method: &str, request: &Value, notify: Notify) -> io::Result<Value> {
        let token = required(request, "token")?;
        match method {
            "runtime:start" => self.start(token, request, notify),
            "runtime:write" | "runtime:control" => {
                let child = self
                    .0
                    .lock()
                    .unwrap()
                    .processes
                    .get(token)
                    .cloned()
                    .ok_or_else(|| io::Error::other("执行器已退出"))?;
                let frame = request
                    .get("frame")
                    .ok_or_else(|| io::Error::other("缺少协议帧"))?;
                if method == "runtime:control" {
                    child
                        .control
                        .as_ref()
                        .ok_or_else(|| io::Error::other("执行器没有命令通道"))?
                        .try_send(frame.clone())
                        .map_err(io::Error::other)?;
                } else {
                    child.write(frame)?;
                }
                Ok(Value::Null)
            }
            "runtime:close" => {
                let child = self.0.lock().unwrap().processes.get(token).cloned();
                if let Some(child) = child {
                    child.close()?;
                }
                Ok(Value::Null)
            }
            _ => Err(io::Error::other("未知的执行器操作")),
        }
    }

    fn start(&self, token: &str, request: &Value, notify: Notify) -> io::Result<Value> {
        let exe = Path::new(required(request, "executable")?);
        let cwd = Path::new(required(request, "cwd")?);
        if !cwd.is_absolute() {
            return Err(io::Error::other("工作目录必须为绝对路径"));
        }
        let mut command = Command::new(exe);
        command
            .current_dir(cwd)
            .env_clear()
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for arg in request["args"]
            .as_array()
            .ok_or_else(|| io::Error::other("无效的启动参数"))?
        {
            command.arg(
                arg.as_str()
                    .ok_or_else(|| io::Error::other("无效的启动参数"))?,
            );
        }
        for (key, value) in request["env"]
            .as_object()
            .ok_or_else(|| io::Error::other("无效的启动环境"))?
        {
            command.env(
                key,
                value
                    .as_str()
                    .ok_or_else(|| io::Error::other("无效的启动环境"))?,
            );
        }

        command.env_remove("ENTROTECT_DSH_CONTROL_PIPE");
        let control = if request["deepseekControl"] == true {
            if token.len() != 36 || !token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                return Err(io::Error::other("无效的命令通道标识"));
            }
            let name = format!(r"\\.\pipe\entrotect-dsh-{token}");
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&name)?;
            command.env("ENTROTECT_DSH_CONTROL_PIPE", name);
            Some(pipe)
        } else {
            None
        };
        let mut registry = self.0.lock().unwrap();
        if registry.closed || registry.processes.contains_key(token) {
            return Err(io::Error::other("执行器已关闭或重复启动"));
        }
        let job = Arc::new(Job::new()?);
        let mut child = command.spawn()?;
        if let Err(e) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let pid = child.id();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let mut control_task = None;
        let control = control.map(|pipe| {
            let (sender, receiver) = mpsc::channel(64);
            let owner = job.clone();
            let notify = notify.clone();
            let token = token.to_owned();
            control_task = Some(tokio::spawn(async move {
                if let Err(error) = run_control_pipe(pipe, owner, receiver).await {
                    notify(json!({"token":token,"kind":"controlError","text":error.to_string()}));
                }
            }));
            sender
        });
        let process = Arc::new(Process {
            input: Mutex::new(child.stdin.take()),
            job,
            control,
            exited: Mutex::new(false),
            exit: Condvar::new(),
        });
        registry.processes.insert(token.into(), process.clone());
        drop(registry);

        let output = read_pipe(stdout, token, "line", notify.clone());
        let diagnostic = read_pipe(stderr, token, "diagnostic", notify.clone());
        let table = self.0.clone();
        let key = token.to_owned();
        thread::spawn(move || {
            let status = child.wait();
            if let Some(task) = control_task {
                task.abort();
            }
            // A launcher may leave a descendant holding one of its pipe handles open.
            let _ = process.job.terminate();
            let _ = output.join();
            let _ = diagnostic.join();
            let reason = match status {
                Ok(status) => format!("执行器已退出 ({status})"),
                Err(e) => e.to_string(),
            };
            notify(json!({"token":key,"kind":"exit","text":reason}));
            table.lock().unwrap().processes.remove(&key);
            *process.exited.lock().unwrap() = true;
            process.exit.notify_all();
        });
        Ok(json!(pid))
    }

    pub fn stop_all(&self) {
        let mut registry = self.0.lock().unwrap();
        registry.closed = true;
        for child in registry.processes.values() {
            let _ = child.job.terminate();
        }
    }
}
fn required<'a>(v: &'a Value, key: &str) -> io::Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("缺少 {key}")))
}
fn read_pipe(
    reader: impl io::Read + Send + 'static,
    token: &str,
    kind: &'static str,
    notify: Notify,
) -> thread::JoinHandle<()> {
    let token = token.to_owned();
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) => break,
                Ok(_) => {
                    if kind == "line" {
                        if bytes.last() == Some(&b'\n') {
                            bytes.pop();
                        }
                        if bytes.last() == Some(&b'\r') {
                            bytes.pop();
                        }
                    }
                    notify(
                        json!({"token":token,"kind":kind,"text":String::from_utf8_lossy(&bytes)}),
                    );
                }
                Err(e) => {
                    notify(json!({"token":token,"kind":"error","text":e.to_string()}));
                    break;
                }
            }
        }
    })
}
