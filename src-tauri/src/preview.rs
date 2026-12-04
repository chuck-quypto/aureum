//! A UI preview server for reviewing screens in an ordinary browser.
//!
//! It runs Aureum's real commands against a freshly built demo vault on a
//! mock Tauri runtime and answers them over HTTP on 127.0.0.1, so
//! `frontend/preview.html` (served by `npm run dev`) shows every page with
//! made-up data. It never opens the owner's vault. Start it with:
//!
//! ```sh
//! cargo test -p aureum-desktop preview::serve -- --ignored --nocapture
//! npm run dev   # then open http://127.0.0.1:1420/preview.html
//! ```

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use tauri::Manager;
use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets};

use crate::vault::{SessionPolicy, Worker};

const ADDRESS: &str = "127.0.0.1:1421";

#[test]
#[ignore = "a long-running preview server, started by hand"]
fn serve() {
    let dir = tempfile::tempdir().expect("temporary folder");
    let worker = Worker::start(dir.path().join("aureum"), SessionPolicy::default())
        .expect("start the vault worker");
    worker.open_demo().expect("open the demo vault");

    let app = mock_builder()
        .invoke_handler(aureum_handlers!())
        .build(mock_context(noop_assets()))
        .expect("build the preview app");
    app.manage(worker);
    let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("preview window");

    let listener = TcpListener::bind(ADDRESS).expect("bind the preview address");
    println!("Aureum preview commands on http://{ADDRESS} (demo vault)");
    for stream in listener.incoming().flatten() {
        let webview = webview.clone();
        std::thread::spawn(move || {
            if let Err(e) = answer(&webview, stream) {
                eprintln!("preview request failed: {e}");
            }
        });
    }
}

fn answer(
    webview: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    stream: TcpStream,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let method = line.split_whitespace().next().unwrap_or("").to_owned();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;

    let reply = if method == "POST" {
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let cmd = request["cmd"].as_str().unwrap_or("").to_owned();
        let args = request
            .get("args")
            .cloned()
            .unwrap_or(serde_json::json!({}));
        let response = get_ipc_response(
            webview,
            tauri::webview::InvokeRequest {
                cmd,
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "tauri://localhost".parse().expect("url"),
                body: tauri::ipc::InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        match response {
            Ok(body) => serde_json::json!({ "ok": body.deserialize::<serde_json::Value>().unwrap_or_default() }),
            Err(error) => serde_json::json!({ "err": error }),
        }
        .to_string()
    } else {
        String::new()
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: content-type\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )
}
