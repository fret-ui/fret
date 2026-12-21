use super::*;
use std::net::TcpStream;

const WAIT: Duration = Duration::from_secs(5);

fn config(endpoint: ExternalDriverEndpoint) -> ExternalDriverConfig {
    ExternalDriverConfig {
        endpoint,
        limits: ExternalDriverLimits::default(),
    }
}

// Read just the first byte, then fill the output buffers. The worker handles
// one request at a time, so a pending reply prevents the next dispatch.
fn drop_with_backpressure(
    runtime: ExternalDriverRuntime,
    mut requests: impl Write,
    mut responses: impl Read,
) {
    let request = DriverRequest {
        token: runtime.report.token().map(str::to_owned),
        ..DriverRequest::default()
    };
    let mut line = serde_json::to_vec(&request).unwrap();
    line.push(b'\n');
    let response = DriverResponse {
        result: Some(serde_json::Value::String(
            "x".repeat(MAX_MESSAGE_BYTES - 128),
        )),
        ..DriverResponse::default()
    };
    requests.write_all(&line).unwrap();
    let pending = runtime.pending.recv_timeout(WAIT).unwrap();
    pending.reply.send(response.clone()).unwrap();
    let mut first = [0];
    responses.read_exact(&mut first).unwrap();
    assert_eq!(first, [b'{']);
    let start = Instant::now();
    loop {
        requests.write_all(&line).unwrap();
        match runtime.pending.recv_timeout(Duration::from_millis(100)) {
            Ok(next) => next.reply.send(response.clone()).unwrap(),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(error) => panic!("worker stopped before drop: {error}"),
        }
        assert!(start.elapsed() < WAIT, "output never backed up");
    }

    let worker = Arc::downgrade(&runtime.active);
    let start = Instant::now();
    drop(runtime);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(worker.upgrade().is_none(), "driver worker is still running");
}

#[test]
fn external_driver_stdio_delivers_the_last_reply_on_shutdown() {
    let (stdin, mut requests) = io::pipe().unwrap();
    let (mut responses, stdout) = io::pipe().unwrap();
    let mut runtime = ExternalDriverRuntime::spawn_with_stdio(
        config(ExternalDriverEndpoint::Stdin),
        None,
        stdin.into(),
        stdout.into(),
    )
    .unwrap();
    requests
        .write_all(b"{\"version\":1,\"command\":\"shutdown\"}\n")
        .unwrap();
    let pending = runtime.pending.recv_timeout(WAIT).unwrap();
    runtime.executor.closed = true;
    let response = DriverResponse {
        result: Some(serde_json::json!({"shutdown": true})),
        ..DriverResponse::default()
    };
    pending.reply.send(response.clone()).unwrap();
    drop(runtime);
    let mut bytes = Vec::new();
    responses.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, response_bytes(response, MAX_MESSAGE_BYTES).unwrap());
}

#[test]
fn external_driver_drop_interrupts_a_full_stdout_pipe() {
    let (stdin, requests) = io::pipe().unwrap();
    let (responses, stdout) = io::pipe().unwrap();
    let runtime = ExternalDriverRuntime::spawn_with_stdio(
        config(ExternalDriverEndpoint::Stdin),
        None,
        stdin.into(),
        stdout.into(),
    )
    .unwrap();
    drop_with_backpressure(runtime, requests, responses);
}

#[test]
fn external_driver_drop_releases_tcp_listener_with_a_slow_peer() {
    let runtime = ExternalDriverRuntime::start(config(ExternalDriverEndpoint::Tcp(
        (std::net::Ipv4Addr::LOCALHOST, 0).into(),
    )))
    .unwrap();
    let ExternalDriverEndpoint::Tcp(address) = *runtime.report.endpoint() else {
        panic!()
    };
    let client = TcpStream::connect_timeout(&address, WAIT).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.set_write_timeout(Some(WAIT)).unwrap();
    drop_with_backpressure(runtime, &client, &client);
    assert!(TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_err());
}

#[cfg(unix)]
#[test]
fn external_driver_drop_removes_unix_listener_with_a_slow_peer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.sock");
    let runtime =
        ExternalDriverRuntime::start(config(ExternalDriverEndpoint::Unix(path.clone()))).unwrap();
    let client = std::os::unix::net::UnixStream::connect(&path).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.set_write_timeout(Some(WAIT)).unwrap();
    drop_with_backpressure(runtime, &client, &client);
    assert!(!path.exists());
    std::os::unix::net::UnixListener::bind(path).unwrap();
}

#[test]
fn external_driver_frame_checks_stop_and_deadline_between_writes() {
    let stop = AtomicBool::new(false);
    let result = write_frame(b"ab", &stop, Instant::now() + WAIT, |_, _| {
        stop.store(true, Ordering::Release);
        Ok(1)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    stop.store(false, Ordering::Release);
    let result = write_frame(b"a", &stop, Instant::now(), |_, _| panic!("late write"));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}
