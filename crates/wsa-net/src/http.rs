// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One WinHTTP request (`Open` and `ReadBody` of `legacy/src/net/Downloader.cpp`).
//!
//! Every request gets its own session: the system proxy settings (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`:
//! the WinHTTP proxy, else Internet Options / WPAD), the C++ time-outs (name lookup and connect,
//! then each send and receive), IPv6 fast fallback, HTTP/2 when asked, and no `https` → `http`
//! redirects. HTTPS only, except plain HTTP to this computer ([`crate::policy::check_scheme`]).
#![allow(unsafe_code)]

use std::ffi::c_void;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTP,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_OPTION_IPV6_FAST_FALLBACK,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_PROTOCOL_FLAG_HTTP2,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use wsa_hyperv::StopToken;

use crate::policy::{Scheme, check_scheme, range_header};
use crate::sys::{from_wide, wide};
use crate::watch::Watch;
use crate::{NetError, Step};

/// The `User-Agent` of every request (`WSA-Rust/<version>`).
pub const USER_AGENT: &str = concat!("WSA-Rust/", env!("CARGO_PKG_VERSION"));

fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last error; no arguments.
    unsafe { GetLastError() }
}

/// A session or connection handle, closed on drop.
struct Internet(*mut c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: owned here and closed once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// A request watched by a [`Watch`]: closed here unless the watch has closed it already.
pub(crate) struct Request<'w> {
    handle: *mut c_void,
    watch: &'w Watch,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if !self.watch.disarm() {
            // SAFETY: the watch did not close it, and after `disarm` it never will: closed once.
            unsafe { WinHttpCloseHandle(self.handle) };
        }
    }
}

/// An answered request. Fields drop in order: the request first, then its connection and session.
pub(crate) struct Http<'w> {
    pub(crate) request: Request<'w>,
    _connection: Internet,
    _session: Internet,
    pub(crate) status: u32,
}

/// The parts of a URL `Open` uses.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Path and extra information (query): what the request asks for.
    pub(crate) object: String,
    pub(crate) secure: bool,
}

/// `WinHttpCrackUrl` with the C++ buffer sizes (host 256, path 2048, extra 2048 units), then the
/// HTTPS-only rule.
pub(crate) fn crack(url: &str) -> Result<Target, NetError> {
    let url_w = wide(url);
    let mut host = [0u16; 256];
    let mut path = [0u16; 2048];
    let mut extra = [0u16; 2048];
    let mut uc = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: host.as_mut_ptr(),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: path.as_mut_ptr(),
        dwUrlPathLength: path.len() as u32,
        lpszExtraInfo: extra.as_mut_ptr(),
        dwExtraInfoLength: extra.len() as u32,
        ..Default::default()
    };
    // SAFETY: `url_w` is NUL-terminated (length 0 = up to the NUL); each component buffer is
    // writable for the length given in `uc`, and all outlive the call.
    if unsafe { WinHttpCrackUrl(url_w.as_ptr(), 0, 0, &raw mut uc) } == 0 {
        return Err(NetError::InvalidUrl { code: last_error() });
    }
    let part = |buf: &[u16], len: u32| from_wide(&buf[..(len as usize).min(buf.len())]);
    let host = part(&host, uc.dwHostNameLength);
    let scheme = match uc.nScheme {
        WINHTTP_INTERNET_SCHEME_HTTPS => Scheme::Https,
        WINHTTP_INTERNET_SCHEME_HTTP => Scheme::Http,
        _ => Scheme::Other,
    };
    let secure = check_scheme(scheme, &host)?;
    let object = part(&path, uc.dwUrlPathLength) + &part(&extra, uc.dwExtraInfoLength);
    Ok(Target {
        host,
        port: uc.nPort,
        object,
        secure,
    })
}

/// Sends one request, watched by `watch`. `from` > 0 asks for the bytes from that offset on
/// (Range). `http2` false: HTTP/1.1 only. `connect_ms`: name lookup and connection; `io_ms`: each
/// send and receive.
pub(crate) fn open<'w>(
    url: &str,
    verb: &str,
    from: u64,
    connect_ms: u32,
    io_ms: u32,
    http2: bool,
    watch: &'w Watch,
) -> Result<Http<'w>, NetError> {
    let target = crack(url)?;
    let agent = wide(USER_AGENT);
    // SAFETY: a NUL-terminated agent; no proxy name or bypass list (null).
    let session = Internet(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(NetError::Http {
            step: Step::Api("WinHttpOpen"),
            code: last_error(),
        });
    }
    let (c, io) = (clamp(connect_ms), clamp(io_ms));
    // SAFETY: a live session handle; plain integers.
    unsafe { WinHttpSetTimeouts(session.0, c, c, io, io) };
    // IPv6 fast fallback (Happy Eyeballs): on a network whose IPv6 leads nowhere the connection goes
    // over IPv4 at once instead of after the connect time-out (#66). Windows 10 refuses the option.
    set_option(session.0, WINHTTP_OPTION_IPV6_FAST_FALLBACK, 1);
    if http2 {
        set_option(
            session.0,
            WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
            WINHTTP_PROTOCOL_FLAG_HTTP2,
        ); // GitHub's CDN speaks HTTP/2
    }

    let host = wide(&target.host);
    // SAFETY: a live session; a NUL-terminated host name.
    let connection = Internet(unsafe { WinHttpConnect(session.0, host.as_ptr(), target.port, 0) });
    if connection.0.is_null() {
        return Err(NetError::Http {
            step: Step::Connect,
            code: last_error(),
        });
    }
    let verb_w = wide(verb);
    let object = wide(&target.object);
    // SAFETY: a live connection; NUL-terminated verb and object; default version, no referrer, the
    // default accept types (null).
    let handle = unsafe {
        WinHttpOpenRequest(
            connection.0,
            verb_w.as_ptr(),
            object.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            if target.secure { WINHTTP_FLAG_SECURE } else { 0 },
        )
    };
    if handle.is_null() {
        return Err(NetError::Http {
            step: Step::Api("WinHttpOpenRequest"),
            code: last_error(),
        });
    }
    watch.arm(handle);
    let request = Request { handle, watch };
    set_option(
        request.handle,
        WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    );

    let range = range_header(from);
    let range_w = wide(&range);
    let (headers, headers_len) = if range.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (range_w.as_ptr(), u32::MAX)
    };
    // SAFETY: the request handle (possibly closed meanwhile by the watch: the call then fails);
    // NUL-terminated headers with length -1, or none; no body.
    if unsafe { WinHttpSendRequest(request.handle, headers, headers_len, std::ptr::null(), 0, 0, 0) } == 0 {
        return Err(NetError::Http {
            step: Step::Request,
            code: last_error(),
        });
    }
    watch.connected(); // sent: the connection and its local address exist while the answer is awaited
    // SAFETY: as above; the reserved argument is null.
    if unsafe { WinHttpReceiveResponse(request.handle, std::ptr::null_mut()) } == 0 {
        return Err(NetError::Http {
            step: Step::Request,
            code: last_error(),
        });
    }
    let mut status = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `status` is a writable DWORD of `size` bytes; no header name, no index.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.handle,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&raw mut status).cast(),
            &raw mut size,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(NetError::Http {
            step: Step::Status,
            code: last_error(),
        });
    }
    Ok(Http {
        request,
        _connection: connection,
        _session: session,
        status,
    })
}

fn clamp(ms: u32) -> i32 {
    i32::try_from(ms).unwrap_or(i32::MAX)
}

/// `WinHttpSetOption` with a DWORD; a refused option changes nothing (as in the C++).
fn set_option(handle: *mut c_void, option: u32, value: u32) {
    // SAFETY: a live WinHTTP handle; `value` is a DWORD that outlives the call, its size passed.
    unsafe { WinHttpSetOption(handle, option, (&raw const value).cast(), size_of::<u32>() as u32) };
}

/// Reads the response body in chunks of up to 1 MiB; `sink` returns an error to stop with it.
pub(crate) fn read_body(
    request: &Request<'_>,
    stop: &StopToken,
    mut sink: impl FnMut(&[u8]) -> Result<(), NetError>,
) -> Result<(), NetError> {
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        if stop.is_stopped() {
            return Err(NetError::Canceled);
        }
        let mut available = 0u32;
        // SAFETY: the request handle (a closed one makes the call fail); `available` is writable.
        if unsafe { WinHttpQueryDataAvailable(request.handle, &raw mut available) } == 0 {
            return Err(NetError::Http {
                step: Step::Downloading,
                code: last_error(),
            });
        }
        if available == 0 {
            return Ok(());
        }
        let want = available.min(buffer.len() as u32);
        let mut read = 0u32;
        // SAFETY: `buffer` is writable for `want` <= its length bytes; `read` is writable.
        if unsafe { WinHttpReadData(request.handle, buffer.as_mut_ptr().cast(), want, &raw mut read) } == 0 {
            return Err(NetError::Http {
                step: Step::Downloading,
                code: last_error(),
            });
        }
        if read == 0 {
            return Ok(());
        }
        sink(&buffer[..(read as usize).min(buffer.len())])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cracks_https_and_localhost_http() {
        let t = crack("https://github.com/rtaparay/wsa/releases/latest/download/manifest.json?x=1").unwrap();
        assert_eq!(t.host, "github.com");
        assert_eq!(t.port, 443);
        assert!(t.secure);
        assert_eq!(t.object, "/rtaparay/wsa/releases/latest/download/manifest.json?x=1");

        let t = crack("http://localhost:8080/wsa-rust/manifest.json").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.secure), ("localhost", 8080, false));
        let t = crack("http://127.0.0.1/a").unwrap();
        assert_eq!((t.port, t.secure), (80, false));
    }

    #[test]
    fn refuses_plain_http_elsewhere_and_bad_urls() {
        assert_eq!(crack("http://example.com/manifest.json"), Err(NetError::HttpsOnly));
        assert!(matches!(
            crack("ftp://localhost/x"),
            Err(NetError::HttpsOnly | NetError::InvalidUrl { .. })
        ));
        assert!(matches!(crack("not a url"), Err(NetError::InvalidUrl { .. })));
        let long = format!("https://example.com/{}", "a".repeat(3000));
        assert!(matches!(crack(&long), Err(NetError::InvalidUrl { .. })));
    }

    #[test]
    fn user_agent() {
        assert!(USER_AGENT.starts_with("WSA-Rust/"));
    }
}
