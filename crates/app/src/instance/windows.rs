use super::*;
use std::ffi::c_void;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
    SECURITY_IDENTIFICATION, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

const BUFFER: u32 = 64 * 1024;

// The only instance of the pipe. It is reused for every client, so the
// name is never free for another program to take.
pub struct Server(pub Stream);

pub struct Client {
    pub name: String,
    pub user: String,
}

pub struct Stream {
    pipe: OwnedHandle,
    done: OwnedHandle,
    pub until: Instant,
}

pub fn claim(dir: &Path) -> io::Result<Claim> {
    let user = current_user()?;
    let folder = blake3::hash(dir.as_os_str().as_encoded_bytes()).to_hex();
    let name = format!(r"\\.\pipe\hoardling-{user}-{}", &folder[..32]);
    // Names the owner, because the pipe of an elevated process would
    // otherwise belong to all administrators.
    match create(&name, &format!("O:{user}D:P(A;;GA;;;{user})")) {
        Ok(pipe) => {
            let stream = Stream::new(pipe, Instant::now())?;
            Ok(Claim::First(super::Server(Server(stream))))
        }
        Err(e) if is(&e, ERROR_ACCESS_DENIED) || is(&e, ERROR_PIPE_BUSY) => {
            Ok(Claim::Running(super::Client(Client { name, user })))
        }
        Err(e) => Err(e),
    }
}

/// Fails if there is a pipe with this name, whoever made it.
pub fn create(name: &str, rights: &str) -> io::Result<OwnedHandle> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the descriptor lives until the pipe is made, and the new
    // handle has no other owner.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(rights),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let descriptor = Allocated(descriptor.0);
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let pipe = CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            BUFFER,
            BUFFER,
            0,
            Some(&security),
        );
        if pipe.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(pipe.0))
    }
}

impl Server {
    pub fn next(&mut self, talk: impl FnOnce(&mut Stream)) -> io::Result<()> {
        let stream = &mut self.0;
        let joined = match stream.finish(INFINITE, |pipe, state| {
            // SAFETY: see `finish`.
            unsafe { ConnectNamedPipe(pipe, Some(state)) }
        }) {
            // The client was quicker than this call.
            Err(e) if is(&e, ERROR_PIPE_CONNECTED) => Ok(()),
            joined => joined.map(drop),
        };
        if joined.is_ok() {
            talk(stream);
            // Disconnecting throws away what the client has not read yet,
            // so let it hang up first.
            let _ = stream.read(&mut [0]);
        }
        // SAFETY: the pipe is open for as long as `stream` is.
        let _ = unsafe { DisconnectNamedPipe(stream.handle()) };
        joined
    }
}

impl Client {
    pub fn connect(&self, until: Instant) -> io::Result<Stream> {
        let pipe = File::options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            // Whoever made the pipe may learn who we are, but not act as us.
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(&self.name)
            .map_err(|e| {
                if is(&e, ERROR_ACCESS_DENIED) {
                    not_ours()
                } else {
                    e
                }
            })?;
        let stream = Stream::new(pipe.into(), until)?;
        // Any program could have taken the name before we started.
        if owner(stream.handle())? != self.user {
            return Err(not_ours());
        }
        Ok(stream)
    }
}

fn not_ours() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Hoardling is already running as an administrator or another user",
    )
}

/// The pipe is busy with another client.
pub fn not_ready(e: &io::Error) -> bool {
    is(e, ERROR_PIPE_BUSY)
}

impl Stream {
    fn new(pipe: OwnedHandle, until: Instant) -> io::Result<Stream> {
        // SAFETY: the new handle has no other owner.
        let done = unsafe {
            let event = CreateEventW(None, true, false, PCWSTR::null())?;
            OwnedHandle::from_raw_handle(event.0)
        };
        Ok(Stream { pipe, done, until })
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.pipe.as_raw_handle())
    }

    /// Starts an operation and waits until it is over or, after `limit`
    /// milliseconds, cancelled. What it uses only has to live that long.
    fn finish(
        &self,
        limit: u32,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        let mut state = OVERLAPPED {
            hEvent: HANDLE(self.done.as_raw_handle()),
            ..Default::default()
        };
        let state = &raw mut state;
        let mut moved = 0;
        match start(self.handle(), state).map_err(io::Error::from) {
            Err(e) if !is(&e, ERROR_IO_PENDING) => return Err(e),
            _ => {}
        }
        // SAFETY: both handles belong to `self`, and the last call returns
        // only when the system is done with `state` and the buffer.
        let result = unsafe {
            if WaitForSingleObject(HANDLE(self.done.as_raw_handle()), limit) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.handle(), Some(state));
            }
            GetOverlappedResult(self.handle(), state, &mut moved, true)
        };
        match result.map_err(io::Error::from) {
            Err(e) if is(&e, ERROR_OPERATION_ABORTED) => Err(timed_out()),
            result => result.map(|()| moved as usize),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.finish(time_left(self.until)?, |pipe, state| {
            // SAFETY: see `finish`.
            unsafe { ReadFile(pipe, Some(buf), None, Some(state)) }
        });
        match result {
            Err(e) if is(&e, ERROR_BROKEN_PIPE) || is(&e, ERROR_PIPE_NOT_CONNECTED) => Ok(0),
            result => result,
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.finish(time_left(self.until)?, |pipe, state| {
            // SAFETY: see `finish`.
            unsafe { WriteFile(pipe, Some(buf), None, Some(state)) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is(e: &io::Error, code: WIN32_ERROR) -> bool {
    e.raw_os_error() == Some(code.0 as i32)
}

fn current_user() -> io::Result<String> {
    let mut token = HANDLE::default();
    // The account and its longest possible id take 84 bytes. Whole words,
    // because the answer starts with a pointer.
    let mut account = [0u64; 16];
    let mut length = 0;
    // SAFETY: the size given is that of `account`, which outlives its use.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenUser,
            Some(account.as_mut_ptr().cast()),
            size_of_val(&account) as u32,
            &mut length,
        )?;
        id_text((*account.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// Whether this process has more rights than the user's normal programs. Those
/// can still connect, because Windows does not label the pipe. If Windows does
/// not say, the answer is the careful one.
pub fn elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut length = 0;
    // SAFETY: the size given is that of `elevation`.
    let asked = unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).and_then(|()| {
            let token = OwnedHandle::from_raw_handle(token.0);
            GetTokenInformation(
                HANDLE(token.as_raw_handle()),
                TokenElevation,
                Some((&raw mut elevation).cast()),
                size_of_val(&elevation) as u32,
                &mut length,
            )
        })
    };
    asked.is_err() || elevation.TokenIsElevated != 0
}

fn owner(pipe: HANDLE) -> io::Result<String> {
    let mut id = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `id` points into the descriptor, which is freed after its use.
    unsafe {
        GetSecurityInfo(
            pipe,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut id),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
        .ok()?;
        let _descriptor = Allocated(descriptor.0);
        id_text(id)
    }
}

/// # Safety
/// `id` must point to a valid security identifier.
unsafe fn id_text(id: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: the text is copied before it is freed.
    unsafe {
        ConvertSidToStringSidW(id, &mut text)?;
        let _text = Allocated(text.0.cast());
        text.to_string().map_err(io::Error::other)
    }
}

pub struct Allocated(pub *mut c_void);

impl Drop for Allocated {
    fn drop(&mut self) {
        // SAFETY: the system allocated it for us, and it is freed once.
        unsafe {
            LocalFree(Some(HLOCAL(self.0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Client;
    use super::super::tests::{first, running};
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{
        CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, DACL_SECURITY_INFORMATION,
        ImpersonateLoggedOnUser, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        RevertToSelf, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PWSTR};

    fn text(descriptor: PSECURITY_DESCRIPTOR) -> String {
        let mut text = PWSTR::null();
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .unwrap();
            let _descriptor = Allocated(descriptor.0);
            let _text = Allocated(text.0.cast());
            text.to_string().unwrap()
        }
    }

    fn rights(pipe: HANDLE) -> String {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            GetSecurityInfo(
                pipe,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut descriptor),
            )
            .ok()
            .unwrap();
        }
        text(descriptor)
    }

    // Windows shortens some names, so what we expect has to go through it.
    fn as_windows_writes(rights: &str) -> String {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(rights),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
            .unwrap();
        }
        text(descriptor)
    }

    // Windows keeps everything about us except the right to be let in as
    // `user`, which is how any other account looks to the pipe.
    fn connect_without_being(user: &str, client: &Client) -> io::Result<Stream> {
        let mut id = PSID::default();
        let mut ours = HANDLE::default();
        let mut other = HANDLE::default();
        unsafe {
            ConvertStringSidToSidW(&HSTRING::from(user), &mut id).unwrap();
            let id = Allocated(id.0);
            let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE;
            OpenProcessToken(GetCurrentProcess(), access, &mut ours).unwrap();
            let ours = OwnedHandle::from_raw_handle(ours.0);
            let without = [SID_AND_ATTRIBUTES {
                Sid: PSID(id.0),
                Attributes: 0,
            }];
            CreateRestrictedToken(
                HANDLE(ours.as_raw_handle()),
                CREATE_RESTRICTED_TOKEN_FLAGS(0),
                Some(&without),
                None,
                None,
                &mut other,
            )
            .unwrap();
            let other = OwnedHandle::from_raw_handle(other.0);
            ImpersonateLoggedOnUser(HANDLE(other.as_raw_handle())).unwrap();
            let result = client.0.connect(Instant::now() + TURN_LIMIT);
            RevertToSelf().unwrap();
            result
        }
    }

    #[test]
    fn other_users_cannot_connect() {
        let dir = tempfile::tempdir().unwrap();
        let server = first(dir.path());
        let client = running(dir.path());
        let user = client.0.user.clone();
        // FA is what all rights come to on a pipe.
        assert_eq!(
            rights(server.0.0.handle()),
            as_windows_writes(&format!("O:{user}D:P(A;;FA;;;{user})"))
        );

        let error = connect_without_being(&user, &client).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

        // The same caller gets into a pipe that is open to everyone.
        let name = format!("{}-open", client.0.name);
        let _open = create(&name, &format!("O:{user}D:(A;;GA;;;WD)")).unwrap();
        let open = Client(super::Client {
            name,
            user: user.clone(),
        });
        connect_without_being(&user, &open).unwrap();
    }

    #[test]
    fn a_pipe_of_another_user_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        first(dir.path())
            .serve(|command| panic!("{command:?} got through"))
            .unwrap();
        let name = running(dir.path()).0.name;
        // Expecting somebody else makes our own pipe the foreign one.
        let user = "S-1-5-18".to_string();
        let error = Client(super::Client { name, user })
            .send(&Command::Show)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn letter_case_does_not_matter() {
        let dir = tempfile::tempdir().unwrap();
        let _server = first(&dir.path().join("Data"));
        running(&dir.path().join("DATA"));
    }
}
