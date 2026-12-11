//! Password logins for background connections. `ssh` asks through `SSH_ASKPASS`, which points
//! to Fragua's own executable: started that way (it finds [`TOKEN_ENV`] in its environment) it
//! runs [`client_main`] instead of the app, fetches the answer from the running Fragua over a
//! loopback socket guarded by a one-time random token, prints it and exits.
//!
//! The password stays in Fragua's memory: it is not in any environment variable, argument or
//! file, the socket only accepts 127.0.0.1, it answers once (a second prompt, i.e. a wrong
//! password, gets nothing so ssh fails and the user is asked again), and it closes after a
//! minute either way.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use crate::connection::Auth;

pub const TOKEN_ENV: &str = "FRAGUA_ASKPASS_TOKEN";
pub const PORT_ENV: &str = "FRAGUA_ASKPASS_PORT";
const LIFETIME: Duration = Duration::from_secs(60);

/// Serve `secret` once to the helper and return the [`Auth`] that makes ssh use it.
pub fn serve(secret: String) -> std::io::Result<Auth> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let mut raw = [0u8; 24];
    crate::os::random_bytes(&mut raw)?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let expected = token.clone();
    listener.set_nonblocking(true)?;
    std::thread::Builder::new().name("ssh-askpass".into()).spawn(move || {
        let start = Instant::now();
        while start.elapsed() < LIFETIME {
            match listener.accept() {
                Ok((stream, _)) => {
                    if answer(stream, &expected, &secret) {
                        return; // answered once: done
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return,
            }
        }
    })?;
    let program = std::env::current_exe()?;
    Ok(Auth::Askpass { program, env: vec![(TOKEN_ENV.into(), token), (PORT_ENV.into(), port.to_string())] })
}

/// Answers each prompt with `provider(prompt)`, which may block (e.g. until the user types the
/// password in a dialog). Unlike [`serve`] it answers more than once (a second prompt means
/// the first answer was wrong) and lives for [`PROVIDER_LIFETIME`].
pub type Provider = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub const PROVIDER_LIFETIME: Duration = Duration::from_secs(15 * 60);

pub fn serve_provider(provider: Provider) -> std::io::Result<Auth> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let mut raw = [0u8; 24];
    crate::os::random_bytes(&mut raw)?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let expected = token.clone();
    listener.set_nonblocking(true)?;
    std::thread::Builder::new().name("ssh-askpass".into()).spawn(move || {
        let start = Instant::now();
        while start.elapsed() < PROVIDER_LIFETIME {
            match listener.accept() {
                Ok((stream, _)) => {
                    let (provider, expected) = (provider.clone(), expected.clone());
                    let _ = std::thread::Builder::new().name("ssh-askpass-answer".into()).spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut reader = BufReader::new(&stream);
                        let (mut token, mut prompt) = (String::new(), String::new());
                        if reader.read_line(&mut token).is_err() || token.trim_end() != expected {
                            return;
                        }
                        let _ = reader.read_line(&mut prompt);
                        if let Some(secret) = provider(prompt.trim_end()) {
                            let mut w = &stream;
                            let _ = w.write_all(secret.as_bytes()).and_then(|_| w.write_all(b"\n"));
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return,
            }
        }
    })?;
    let program = std::env::current_exe()?;
    Ok(Auth::Askpass { program, env: vec![(TOKEN_ENV.into(), token), (PORT_ENV.into(), port.to_string())] })
}

/// One helper request: "<token>\n" → "<secret>\n". True when it was answered.
fn answer(stream: TcpStream, token: &str, secret: &str) -> bool {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let mut reader = BufReader::new(&stream);
    if reader.read_line(&mut line).is_err() || line.trim_end() != token {
        return false;
    }
    // Only a password prompt gets the password (not a key's passphrase or a host key
    // question). An old helper sends no prompt line: answer it as before.
    let mut prompt = String::new();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = reader.read_line(&mut prompt);
    let p = prompt.to_lowercase();
    if !p.trim().is_empty() && !(p.contains("password") || p.contains("contraseña")) {
        return false;
    }
    let mut w = &stream;
    w.write_all(secret.as_bytes()).and_then(|_| w.write_all(b"\n")).is_ok()
}

/// Run as the askpass helper (`ssh` started us with the prompt as argument). Exit code for
/// the process: 0 with the secret on stdout, 1 when there is none (ssh then fails).
pub fn client_main() -> i32 {
    let (Ok(token), Ok(port)) = (std::env::var(TOKEN_ENV), std::env::var(PORT_ENV)) else { return 1 };
    let Ok(port) = port.parse::<u16>() else { return 1 };
    let Ok(mut s) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(3)) else { return 1 };
    // The answer may wait for the user to type the password in Fragua.
    let _ = s.set_read_timeout(Some(PROVIDER_LIFETIME));
    let prompt: String = std::env::args().nth(1).unwrap_or_default().replace(['\r', '\n'], " ");
    if s.write_all(format!("{token}\n{prompt}\n").as_bytes()).is_err() {
        return 1;
    }
    let mut secret = String::new();
    if BufReader::new(&s).read_line(&mut secret).unwrap_or(0) == 0 {
        return 1;
    }
    let mut out = std::io::stdout();
    if out.write_all(secret.as_bytes()).and_then(|_| out.flush()).is_err() {
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_gets_the_prompt_and_answers_each_time() {
        let provider: Provider = std::sync::Arc::new(|prompt: &str| prompt.contains("password").then(|| "pw".to_string()));
        let Auth::Askpass { env, .. } = serve_provider(provider).unwrap() else { panic!() };
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
        let port: u16 = get(PORT_ENV).parse().unwrap();
        let ask = |token: &str, prompt: &str| {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            s.write_all(format!("{token}\n{prompt}\n").as_bytes()).unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            line
        };
        let t = get(TOKEN_ENV);
        assert_eq!(ask(&t, "dev@host's password:"), "pw\n");
        assert_eq!(ask(&t, "dev@host's password:"), "pw\n");
        assert_eq!(ask(&t, "Enter passphrase for key"), "");
        assert_eq!(ask("wrong", "password:"), "");
    }

    #[test]
    fn answers_once_and_only_with_the_token() {
        let Auth::Askpass { env, .. } = serve("s3cret".into()).unwrap() else { panic!() };
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
        let port: u16 = get(PORT_ENV).parse().unwrap();
        let ask = |token: &str| {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            s.write_all(format!("{token}\n").as_bytes()).unwrap();
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            line
        };
        assert_eq!(ask("wrong"), "");
        assert_eq!(ask(&get(TOKEN_ENV)), "s3cret\n");
        // Answered: the next prompt (a wrong password) gets nothing.
        let again = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(500));
        if let Ok(mut s) = again {
            let _ = s.write_all(format!("{}\n", get(TOKEN_ENV)).as_bytes());
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            assert_eq!(line, "");
        }
    }
}
