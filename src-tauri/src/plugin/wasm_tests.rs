use super::*;
use std::sync::Arc;
use std::time::Instant;

use crate::ssh::client::SshManager;
use crate::tunnel::manager::TunnelManager;
use crate::vault::VaultManager;

const TIMEOUT: Duration = Duration::from_secs(10);

fn app() -> PluginAppState {
    PluginAppState {
        ssh_manager: Arc::new(tokio::sync::Mutex::new(SshManager::new())),
        tunnel_manager: Arc::new(tokio::sync::Mutex::new(TunnelManager::new())),
        vault_manager: Arc::new(tokio::sync::Mutex::new(VaultManager::new(std::env::temp_dir()))),
        app_handle: None,
        plugin_id: "test".into(),
    }
}

/// A plugin that says nothing to its first event, `init`, and runs `body` on
/// every later one. `$len` is the size of the event, `$n` is free to use.
fn plugin(imports: &str, data: &str, body: &str) -> String {
    let data = data.replace('"', "\\22");
    format!(
        r#"(module
            (import "reach" "read" (func $read (param i32 i32)))
            (import "reach" "call" (func $call (param i32 i32) (result i32)))
            (import "reach" "reply" (func $reply (param i32 i32)))
            {imports}
            (memory (export "memory") 2)
            (global $started (mut i32) (i32.const 0))
            (data (i32.const 0) "{data}")
            (func (export "reach_handle_v1") (param $len i32) (local $n i32)
                (if (i32.eqz (global.get $started))
                    (then (global.set $started (i32.const 1)) (return)))
                {body}))"#
    )
}

async fn load(text: &str, granted: &[PluginPermission], timeout: Duration) -> Result<WasmPlugin, String> {
    let bytes = wat::parse_str(text).expect("the test module is valid");
    WasmPlugin::from_bytes(engine()?, bytes, granted.iter().cloned().collect(), app(), timeout).await
}

/// Ask Reach for `request` from inside a plugin and hand back what it said.
async fn ask(request: &str, granted: &[PluginPermission]) -> Result<Value, String> {
    let body = format!(
        "(local.set $n (call $call (i32.const 0) (i32.const {})))
         (call $read (i32.const 1024) (local.get $n))
         (call $reply (i32.const 1024) (local.get $n))",
        request.len()
    );
    let mut p = load(&plugin("", request, &body), granted, TIMEOUT).await?;
    p.send(json!({}), TIMEOUT).await
}

/// Run `body` as an event and return the error it must end in.
async fn failure(body: &str) -> (WasmPlugin, String) {
    let mut p = load(&plugin("", "", body), &[], TIMEOUT).await.unwrap();
    let e = p.send(json!({}), TIMEOUT).await.unwrap_err();
    (p, e)
}

#[tokio::test]
async fn an_event_reaches_the_plugin_whole() {
    let echo = "(call $read (i32.const 1024) (local.get $len)) (call $reply (i32.const 1024) (local.get $len))";
    let mut p = load(&plugin("", "", echo), &[], TIMEOUT).await.unwrap();
    let v = p.send(json!({ "result": { "name": "\u{3b3}\u{3b5}\u{3b9}\u{3ac}" } }), TIMEOUT).await.unwrap();
    assert_eq!(v["name"], "\u{3b3}\u{3b5}\u{3b9}\u{3ac}");
}

#[tokio::test]
async fn a_granted_call_is_answered() {
    let got = ask(r#"{"fn":"ssh.connections","args":{}}"#, &[PluginPermission::SshListConnections]).await;
    assert_eq!(got.unwrap(), json!([]));
}

/// Every call but `log` needs its own permission, and holding all the others
/// does not help.
#[tokio::test]
async fn a_call_without_its_permission_is_refused() {
    use PluginPermission::*;
    let all = [
        SshExec, SshListConnections, SftpList, SftpRead, SftpWrite, VaultRead, VaultWrite, TunnelManage, Http, Notify, Ui,
    ];
    for (request, needs) in [
        (r#"{"fn":"ssh.exec","args":{"connection":"a","command":"id"}}"#, SshExec),
        (r#"{"fn":"ssh.connections","args":{}}"#, SshListConnections),
        (r#"{"fn":"sftp.list","args":{"connection":"a","path":"/"}}"#, SftpList),
        (r#"{"fn":"sftp.read","args":{"connection":"a","path":"/x"}}"#, SftpRead),
        (r#"{"fn":"sftp.write","args":{"connection":"a","path":"/x","content":""}}"#, SftpWrite),
        (r#"{"fn":"vault.list","args":{}}"#, VaultRead),
        (r#"{"fn":"http.get","args":{"url":"http://127.0.0.1:1/"}}"#, Http),
        (r#"{"fn":"http.post","args":{"url":"http://127.0.0.1:1/","body":""}}"#, Http),
        (r#"{"fn":"notify","args":{"message":"hi","level":"info"}}"#, Notify),
    ] {
        let others: Vec<_> = all.iter().filter(|p| **p != needs).cloned().collect();
        let e = ask(request, &others).await.unwrap_err();
        assert_eq!(e, format!("The plugin does not have the {needs} permission"), "{request}");
    }
    assert!(ask(r#"{"fn":"log","args":{"level":"info","message":"hi"}}"#, &[]).await.is_ok());
    assert!(ask(r#"{"fn":"shell","args":{}}"#, &all).await.is_err());
}

/// WASI is there because Go needs it to start, but it leads nowhere: no
/// folder is open, and there are no variables and no arguments.
#[tokio::test]
async fn the_computer_is_out_of_reach() {
    let imports = r#"
        (import "wasi_snapshot_preview1" "fd_prestat_get" (func $prestat (param i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "path_open"
            (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "environ_sizes_get" (func $environ (param i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "args_sizes_get" (func $args (param i32 i32) (result i32)))"#;
    let body = r#"
        (local.set $n (i32.const 3))
        (loop $next
            (if (i32.eqz (call $prestat (local.get $n) (i32.const 512))) (then unreachable))
            (if (i32.eqz (call $open (local.get $n) (i32.const 0) (i32.const 0) (i32.const 11)
                    (i32.const 0) (i64.const 2) (i64.const 2) (i32.const 0) (i32.const 512)))
                (then unreachable))
            (local.set $n (i32.add (local.get $n) (i32.const 1)))
            (br_if $next (i32.lt_u (local.get $n) (i32.const 64))))
        (drop (call $environ (i32.const 512) (i32.const 516)))
        (if (i32.load (i32.const 512)) (then unreachable))
        (drop (call $args (i32.const 512) (i32.const 516)))
        (if (i32.load (i32.const 512)) (then unreachable))"#;
    let mut p = load(&plugin(imports, "/etc/passwd", body), &[], TIMEOUT).await.unwrap();
    p.send(json!({}), TIMEOUT).await.unwrap();
}

#[tokio::test]
async fn an_import_reach_does_not_offer_is_refused() {
    let e = load(&plugin(r#"(import "env" "system" (func (param i32)))"#, "", ""), &[], TIMEOUT).await;
    assert!(e.err().unwrap().contains("env::system"));
}

/// The timeout works on code that never waits for anything, on the same
/// thread that would have to notice it.
#[tokio::test]
async fn an_endless_loop_is_stopped() {
    let short = Duration::from_millis(300);
    let mut p = load(&plugin("", "", "(loop $l (br $l))"), &[], TIMEOUT).await.unwrap();
    let start = Instant::now();
    assert!(p.send(json!({}), short).await.unwrap_err().contains("took longer"));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert!(p.is_dead());
    assert!(p.send(json!({}), short).await.unwrap_err().contains("has stopped"));

    let at_start = r#"(module (memory (export "memory") 1)
        (func (export "_initialize") (loop $l (br $l))) (func (export "reach_handle_v1") (param i32)))"#;
    assert!(load(at_start, &[], short).await.err().unwrap().contains("took longer"));
}

#[tokio::test]
async fn memory_is_capped() {
    // 128 MiB is 2048 pages, and the plugin starts with 2.
    let body = "(if (i32.ne (memory.grow (i32.const 2047)) (i32.const -1)) (then unreachable))
                (if (i32.eq (memory.grow (i32.const 2046)) (i32.const -1)) (then unreachable))";
    let mut p = load(&plugin("", "", body), &[], TIMEOUT).await.unwrap();
    p.send(json!({}), TIMEOUT).await.unwrap();

    let huge = r#"(module (memory (export "memory") 40000) (func (export "reach_handle_v1") (param i32)))"#;
    assert!(load(huge, &[], TIMEOUT).await.is_err());
}

#[tokio::test]
async fn a_message_outside_its_memory_stops_the_plugin() {
    for (body, why) in [
        ("(call $reply (i32.const 131070) (i32.const 10))", "outside the plugin's memory"),
        ("(call $reply (i32.const -1) (i32.const 10))", "outside the plugin's memory"),
        ("(drop (call $call (i32.const 0) (i32.const -1)))", "over the limit"),
        ("(call $read (i32.const 131071) (local.get $len))", "out of bounds"),
        ("(call $read (i32.const 0) (i32.const 9999))", "are waiting"),
        ("unreachable", "unreachable"),
        ("(call $deep) ", "stack"),
    ] {
        let (p, e) = if body.contains("$deep") {
            let text = plugin("", "", body).replace("(global $started", "(func $deep (call $deep)) (global $started");
            let mut p = load(&text, &[], TIMEOUT).await.unwrap();
            let e = p.send(json!({}), TIMEOUT).await.unwrap_err();
            (p, e)
        } else {
            failure(body).await
        };
        assert!(e.contains(why), "{body}: {e}");
        assert!(p.is_dead(), "{body}");
    }
}

/// A bad answer is the plugin's mistake but does not break it.
#[tokio::test]
async fn an_answer_that_is_not_json_is_an_error() {
    let (p, e) = failure("(call $reply (i32.const 0) (i32.const 4))").await;
    assert!(e.contains("not valid"), "{e}");
    assert!(!p.is_dead());
}

#[tokio::test]
async fn a_file_that_is_not_a_module_is_refused() {
    let got = WasmPlugin::from_bytes(engine().unwrap(), b"print('hi')".to_vec(), HashSet::new(), app(), TIMEOUT).await;
    assert!(got.err().unwrap().contains("Not a plugin"));
}

/// What macOS uses, tried on every system: it answers, and its loops and
/// stray messages end the same way.
#[tokio::test]
async fn the_interpreter_holds_too() {
    let interpreter = new_engine(true).unwrap();
    assert!(interpreter.is_pulley());
    let run = async |body: &str, timeout| {
        let bytes = wat::parse_str(plugin("", "", body)).unwrap();
        let mut p = WasmPlugin::from_bytes(&interpreter, bytes, HashSet::new(), app(), TIMEOUT).await.unwrap();
        p.send(json!({ "result": 7 }), timeout).await
    };
    let echo = "(call $read (i32.const 1024) (local.get $len)) (call $reply (i32.const 1024) (local.get $len))";
    assert_eq!(run(echo, TIMEOUT).await.unwrap(), 7);
    let e = run("(loop $l (br $l))", Duration::from_millis(300)).await.unwrap_err();
    assert!(e.contains("took longer"), "{e}");
    let e = run("(call $reply (i32.const 131070) (i32.const 10))", TIMEOUT).await.unwrap_err();
    assert!(e.contains("outside the plugin's memory"), "{e}");
    let e = run("(drop (i32.load (i32.const 131072)))", TIMEOUT).await.unwrap_err();
    assert!(e.contains("out of bounds"), "{e}");
}

/// A plugin from `sdk/go`, which has to be built there first:
/// `GOOS=wasip1 GOARCH=wasm go build -buildmode=c-shared -o plugin.wasm`
async fn go_plugin(dir: &str, interpret: bool, granted: &[PluginPermission]) -> WasmPlugin {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sdk/go").join(dir).join("plugin.wasm");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("build {} first: {e}", path.display()));
    let engine = new_engine(interpret).unwrap();
    let start = Instant::now();
    let granted = granted.iter().cloned().collect();
    let p = WasmPlugin::from_bytes(&engine, bytes, granted, app(), TIMEOUT).await.unwrap();
    println!("{dir}, interpreted {interpret}: started in {:?}", start.elapsed());
    p
}

#[tokio::test]
#[ignore = "needs the plugins in sdk/go built"]
async fn the_go_example_runs() {
    use PluginPermission::*;
    for interpret in [false, true] {
        let mut p = go_plugin("examples/connections", interpret, &[SshListConnections, Notify, Ui]).await;
        assert!(p.has_ui());
        let start = Instant::now();
        p.hook("session:connected", &json!({ "id": "a" }), TIMEOUT).await.unwrap();
        p.action("count", &json!({}), TIMEOUT).await.unwrap();
        let ui = p.ui("test", TIMEOUT).await.unwrap().unwrap();
        println!("three events in {:?}", start.elapsed());
        assert_eq!(ui.title, "Connections");
        assert!(matches!(&ui.elements[..], [UiElement::Table { .. }, UiElement::Button { .. }]));
        p.unload(TIMEOUT).await;
        assert!(!p.is_dead());
    }
}

#[tokio::test]
#[ignore = "needs the plugins in sdk/go built"]
async fn a_hostile_go_plugin_gets_nowhere() {
    let short = Duration::from_secs(3);
    for interpret in [false, true] {
        let mut p = go_plugin("testdata/probe", interpret, &[]).await;
        for action in ["escape", "ask"] {
            let got = p.action(action, &Value::Null, TIMEOUT).await;
            assert_eq!(got, Ok(()), "{action}");
        }
        for (action, why) in [
            ("loop", "took longer"),
            ("sleep", "took longer"),
            ("hoard", "out of memory"),
            ("panic", "probe panics"),
            ("exit", "exit"),
        ] {
            let mut p = go_plugin("testdata/probe", interpret, &[]).await;
            let timeout = if why == "took longer" { short } else { TIMEOUT };
            let e = p.action(action, &Value::Null, timeout).await.unwrap_err();
            assert!(e.contains(why), "{action}: {e}");
            assert!(p.is_dead(), "{action}");
        }
    }
}
