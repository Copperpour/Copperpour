//! An HTTP proxy that records what a Copperpour process asks for and refuses it,
//! so a test sees every outbound request and none leaves the machine.

use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc::{Receiver, channel},
};

pub struct RefusingProxy {
    address: SocketAddr,
    requests: Receiver<String>,
}

impl RefusingProxy {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, requests) = channel();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut request = String::new();
                let _ = BufReader::new(&socket).read_line(&mut request);
                let _ = socket.write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                if sender.send(request.trim_end().to_owned()).is_err() {
                    break;
                }
            }
        });
        Self { address, requests }
    }

    /// The environment that sends a child's HTTP and HTTPS requests here.
    pub fn env(&self) -> [(&'static str, String); 4] {
        let url = format!("http://{}", self.address);
        [
            ("HTTPS_PROXY", url.clone()),
            ("HTTP_PROXY", url.clone()),
            ("ALL_PROXY", url),
            ("NO_PROXY", String::new()),
        ]
    }

    /// The request lines received since the last call. Connections are served in
    /// order, so everything that arrived before this call is included.
    pub fn requests(&self) -> Vec<String> {
        const END: &str = "END";
        writeln!(TcpStream::connect(self.address).unwrap(), "{END}").unwrap();
        self.requests
            .iter()
            .take_while(|line| line != END)
            .collect()
    }
}
