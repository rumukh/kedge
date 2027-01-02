//! `as_user PROGRAM ARGUMENTS…` runs a program as somebody who isn't an administrator, which is what Windows does by
//! itself for an administrator who hasn't confirmed anything. GitHub's machines run everything with all rights, and
//! nobody has Sepulkit run like that.
#![allow(unsafe_code)]

#[cfg(not(windows))]
fn main() {
    eprintln!("Only Windows needs this.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    match windows::run() {
        Ok(code) => std::process::exit(code),
        Err(problem) => {
            eprintln!("as_user: it didn't start: {problem}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        io,
        mem::{size_of, zeroed},
        ptr::{null, null_mut},
    };

    use windows_sys::Win32::{
        Foundation::{GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation},
        Security::{
            ACL_REVISION, AddAccessAllowedAce, CreateRestrictedToken, CreateWellKnownSid,
            GetLengthSid, GetTokenInformation, InitializeAcl, LUA_TOKEN, SID_AND_ATTRIBUTES,
            SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_DEFAULT_DACL, TOKEN_MANDATORY_LABEL,
            TOKEN_OWNER, TOKEN_USER, TokenDefaultDacl, TokenIntegrityLevel, TokenOwner, TokenUser,
            WELL_KNOWN_SID_TYPE, WinLocalSystemSid, WinMediumLabelSid,
        },
        System::{
            Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
            Environment::GetCommandLineW,
            SystemServices::SE_GROUP_INTEGRITY,
            Threading::{
                CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, INFINITE,
                OpenProcessToken, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
                WaitForSingleObject,
            },
        },
    };

    /// Large enough for a SID, or for a few entries about who may do something. Everything in there is aligned.
    type Room = [u64; 32];

    fn check(result: i32) -> io::Result<()> {
        match result {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    fn known(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Room> {
        let mut sid: Room = [0; 32];
        let mut size = size_of::<Room>() as u32;
        // SAFETY: There's as much room as it says.
        check(unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut size) })?;
        Ok(sid)
    }

    /// What comes after the name of this program.
    fn rest_of_the_line() -> Vec<u16> {
        // SAFETY: It belongs to Windows, ends in a zero and never changes.
        let line: Vec<u16> = unsafe {
            let line = GetCommandLineW();
            (0..)
                .map(|at| *line.add(at))
                .take_while(|it| *it != 0)
                .collect()
        };
        let quote = u16::from(b'"');
        let mut is_quoted = false;
        let end = line.iter().position(|unit| {
            is_quoted ^= *unit == quote;
            !is_quoted && *unit == u16::from(b' ')
        });
        let rest = line.into_iter().skip(end.map_or(usize::MAX, |end| end + 1));
        rest.chain([0]).collect()
    }

    pub fn run() -> io::Result<i32> {
        let mut line = rest_of_the_line();
        let medium = known(WinMediumLabelSid)?;
        let system = known(WinLocalSystemSid)?;
        let (mut user, mut list): (Room, Room) = ([0; 32], [0; 32]);
        let room = size_of::<Room>() as u32;
        // SAFETY: All structures are as large as it says, and what they point to outlives the calls. The handles are
        // open, and they're gone when this program ends.
        unsafe {
            let (mut own, mut token): (HANDLE, HANDLE) = (null_mut(), null_mut());
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ALL_ACCESS,
                &mut own,
            ))?;
            check(CreateRestrictedToken(
                own,
                LUA_TOKEN,
                0,
                null(),
                0,
                null(),
                0,
                null(),
                &mut token,
            ))?;
            let label = TOKEN_MANDATORY_LABEL {
                Label: SID_AND_ATTRIBUTES {
                    Sid: medium.as_ptr().cast_mut().cast(),
                    Attributes: SE_GROUP_INTEGRITY as u32,
                },
            };
            let size = size_of_val(&label) as u32 + GetLengthSid(label.Label.Sid);
            check(SetTokenInformation(
                token,
                TokenIntegrityLevel,
                (&raw const label).cast(),
                size,
            ))?;

            // What its programs make would belong to the administrators otherwise, and nobody could open it again.
            let mut size = 0;
            check(GetTokenInformation(
                own,
                TokenUser,
                user.as_mut_ptr().cast(),
                room,
                &mut size,
            ))?;
            let user = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let owner = TOKEN_OWNER { Owner: user };
            check(SetTokenInformation(
                token,
                TokenOwner,
                (&raw const owner).cast(),
                size_of_val(&owner) as u32,
            ))?;
            let list = list.as_mut_ptr().cast();
            check(InitializeAcl(list, room, ACL_REVISION))?;
            for who in [user, system.as_ptr().cast_mut().cast()] {
                check(AddAccessAllowedAce(list, ACL_REVISION, GENERIC_ALL, who))?;
            }
            let usual = TOKEN_DEFAULT_DACL { DefaultDacl: list };
            check(SetTokenInformation(
                token,
                TokenDefaultDacl,
                (&raw const usual).cast(),
                size_of_val(&usual) as u32,
            ))?;

            let (mut startup, mut started): (STARTUPINFOW, PROCESS_INFORMATION) =
                (zeroed(), zeroed());
            startup.cb = size_of::<STARTUPINFOW>() as u32;
            startup.dwFlags = STARTF_USESTDHANDLES;
            let [input, output, errors] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
                .map(|it| {
                    let handle = GetStdHandle(it);
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
                    handle
                });
            startup.hStdInput = input;
            startup.hStdOutput = output;
            startup.hStdError = errors;
            check(CreateProcessAsUserW(
                token,
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                0,
                null(),
                null(),
                &startup,
                &mut started,
            ))?;
            WaitForSingleObject(started.hProcess, INFINITE);
            let mut code = 0;
            check(GetExitCodeProcess(started.hProcess, &mut code))?;
            Ok(code.cast_signed())
        }
    }
}
