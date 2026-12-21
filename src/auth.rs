//! PAM authentication for the current Unix account. No password logging or storage.
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[repr(C)]
struct Message {
    style: c_int,
    msg: *const c_char,
}
#[repr(C)]
struct Response {
    resp: *mut c_char,
    code: c_int,
}
#[repr(C)]
struct Conv {
    callback:
        unsafe extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int,
    data: *mut c_void,
}
#[link(name = "pam")]
extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conv: *const Conv,
        handle: *mut *mut c_void,
    ) -> c_int;
    fn pam_authenticate(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(handle: *mut c_void, status: c_int) -> c_int;
}
extern "C" {
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn strdup(s: *const c_char) -> *mut c_char;
    fn getuid() -> u32;
    fn getpwuid(uid: u32) -> *const Passwd;
}
#[repr(C)]
struct Passwd {
    name: *const c_char,
}
unsafe extern "C" fn conversation(
    n: c_int,
    msg: *mut *const Message,
    out: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    if n <= 0 || n > 32 || msg.is_null() || out.is_null() {
        return 19;
    }
    let responses = calloc(n as usize, std::mem::size_of::<Response>()) as *mut Response;
    if responses.is_null() {
        return 5;
    }
    for i in 0..n as usize {
        let m = *msg.add(i);
        if m.is_null() {
            for j in 0..i {
                free((*responses.add(j)).resp.cast());
            }
            free(responses.cast());
            return 19;
        }
        match (*m).style {
            1 => {
                let p = strdup(data.cast());
                if p.is_null() {
                    for j in 0..i {
                        free((*responses.add(j)).resp.cast());
                    }
                    free(responses.cast());
                    return 5;
                }
                (*responses.add(i)).resp = p;
            }
            3 | 4 => {}
            _ => {
                for j in 0..i {
                    free((*responses.add(j)).resp.cast());
                }
                free(responses.cast());
                return 19;
            }
        }
    }
    *out = responses;
    0
}
pub fn authenticate(mut password: Vec<u8>) -> bool {
    let result = (|| unsafe {
        let pw = getpwuid(getuid());
        if pw.is_null() {
            return false;
        }
        let user = CStr::from_ptr((*pw).name).to_owned();
        let Ok(secret) = CString::new(password.as_slice()) else {
            return false;
        };
        let conv = Conv {
            callback: conversation,
            data: secret.as_ptr() as *mut c_void,
        };
        let mut handle = std::ptr::null_mut();
        let mut status = pam_start(c"vlock".as_ptr(), user.as_ptr(), &conv, &mut handle);
        if status == 0 {
            status = pam_authenticate(handle, 0);
            if status == 0 {
                status = pam_acct_mgmt(handle, 0);
            }
            pam_end(handle, status);
        }
        let mut secret = secret.into_bytes_with_nul();
        for b in &mut secret {
            std::ptr::write_volatile(b, 0);
        }
        status == 0
    })();
    for b in &mut password {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_wrong_password() {
        assert!(!super::authenticate(
            b"my-wm-test-invalid-password-9f8c7e".to_vec()
        ));
    }
    #[test]
    fn rejects_embedded_nul() {
        assert!(!super::authenticate(vec![0]));
    }
}
