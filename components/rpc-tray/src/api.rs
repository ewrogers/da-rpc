//! Loopback only. Never forward local paths to a proxy or a redirect target.
use crate::settings::Launch;
use serde_json::{Value, json};
use std::time::Duration;

pub const MCP_URL: &str = "http://127.0.0.1:2626/mcp";
const LAUNCH_URL: &str = "http://127.0.0.1:2626/clients/launch";

pub struct Api {
    agent: ureq::Agent,
    mcp: String,
    launch: String,
}

impl Api {
    pub fn new() -> Self {
        Self {
            mcp: MCP_URL.into(),
            launch: LAUNCH_URL.into(),
            agent: ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(2)))
                .build()
                .into(),
        }
    }

    pub fn connected(&self) -> Result<usize, String> {
        let query = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"list_clients","arguments":{}}
        });
        let response = self
            .agent
            .post(&self.mcp)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .content_type("application/json")
            .send(query.to_string())
            .map_err(|e| e.to_string())?;
        if response.status() == 404 {
            return Err("MCP is off. Restart the existing server with --mcp.".into());
        }
        connected_count(&decode(response)?)
    }

    pub fn launch(&self, options: &Launch) -> Result<String, String> {
        let body = serde_json::to_vec(options).map_err(|e| e.to_string())?;
        let response = self
            .agent
            .post(&self.launch)
            .config()
            .timeout_global(Some(Duration::from_secs(40)))
            .build()
            .content_type("application/json")
            .send(&body)
            .map_err(|e| format!("No launch confirmation. Check the game before retrying.\n{e}"))?;
        let result = decode(response)?;
        let pid = result["pid"]
            .as_u64()
            .filter(|pid| *pid > 0)
            .ok_or("No process ID returned. Check the game before retrying.")?;
        Ok(format!("Started Dark Ages (PID {pid})."))
    }
}

fn decode(mut response: ureq::http::Response<ureq::Body>) -> Result<Value, String> {
    let status = response.status();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("Unexpected response from port 2626 ({status})."))?;
    if !status.is_success() {
        return Err(json["error"]["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Server returned {status}.")));
    }
    Ok(json)
}

fn connected_count(response: &Value) -> Result<usize, String> {
    let result = &response["result"];
    if result["isError"] != true
        && let Some(clients) = result["structuredContent"]["clients"].as_array()
    {
        return Ok(clients
            .iter()
            .filter(|c| c["status"] == "connected")
            .count());
    }
    Err("Port 2626 did not return a daRPC MCP client list.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_connected_clients_and_requires_a_working_tool() {
        let mut reply = json!({"result":{"structuredContent":{"clients":[
            {"status":"connected"}, {"status":"initializing"}, {"status":"not_loaded"}
        ]}}});
        assert_eq!(connected_count(&reply), Ok(1));
        reply["result"]["isError"] = true.into();
        assert!(connected_count(&reply).is_err());
        assert!(connected_count(&json!({"status":"ok"})).is_err());
    }

    #[test]
    fn preserves_launch_errors() {
        let response = ureq::http::Response::builder()
            .status(403)
            .body(ureq::Body::builder().data(r#"{"error":{"message":"Access denied"}}"#))
            .unwrap();
        assert_eq!(decode(response), Err("Access denied".into()));
    }

    #[test]
    fn recognizes_a_running_server_and_never_follows_launch_redirects() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let mut api = Api::new();
        api.mcp = format!("{base}/mcp");
        api.launch = format!("{base}/clients/launch");
        let worker = thread::spawn(move || {
            for (path, status, body) in [
                (
                    "/mcp",
                    "200 OK",
                    r#"{"result":{"structuredContent":{"clients":[]}}}"#,
                ),
                ("/clients/launch", "307 Temporary Redirect", "{}"),
            ] {
                let (mut client, _) = server.accept().unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    client.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let headers = String::from_utf8(request).unwrap();
                assert!(headers.starts_with(&format!("POST {path} ")));
                let size: usize = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                client.read_exact(&mut vec![0; size]).unwrap();
                write!(client,"HTTP/1.1 {status}\r\nLocation: /elsewhere\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        assert_eq!(api.connected(), Ok(0));
        assert!(api.launch(&Launch::default()).unwrap_err().contains("307"));
        worker.join().unwrap();
    }
}
