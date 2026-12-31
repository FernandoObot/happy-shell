//! Minimal PAM client loaded at runtime with dlopen (libpam.so.0), so no
//! libpam development headers are needed to build happy-shell.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

const PAM_SUCCESS: c_int = 0;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_BUF_ERR: c_int = 5;
const PAM_NEW_AUTHTOK_REQD: c_int = 12;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: Option<
        extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

struct ConvData {
    password: *const c_char,
}

extern "C" fn conversation(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return 0;
    }
    let data = unsafe { &*(appdata_ptr as *const ConvData) };
    let n = num_msg as usize;
    let responses =
        unsafe { libc::calloc(n, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if responses.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..n {
        let m = unsafe { *msg.add(i) };
        let mut out = PamResponse {
            resp: ptr::null_mut(),
            resp_retcode: 0,
        };
        if !m.is_null() {
            let style = unsafe { (*m).msg_style };
            if style == PAM_PROMPT_ECHO_OFF || style == PAM_PROMPT_ECHO_ON {
                let dup = unsafe { libc::strdup(data.password) };
                if dup.is_null() {
                    unsafe {
                        for j in 0..i {
                            let r = &*responses.add(j);
                            if !r.resp.is_null() {
                                libc::free(r.resp as *mut c_void);
                            }
                        }
                        libc::free(responses as *mut c_void);
                    }
                    return PAM_BUF_ERR;
                }
                out.resp = dup;
            }
        }
        unsafe { *responses.add(i) = out };
    }
    unsafe { *resp = responses };
    0
}

type PamStart =
    unsafe extern "C" fn(*const c_char, *const c_char, *const PamConv, *mut *mut c_void) -> c_int;
type PamAuthenticate = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type PamAcctMgmt = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type PamEnd = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type PamStrerror = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;

fn map_pam_error(
    stage: &str,
    code: c_int,
    handle: *mut c_void,
    strerror: Option<&libloading::Symbol<PamStrerror>>,
) -> String {
    let detail = strerror.and_then(|f| {
        let p = unsafe { f(handle, code) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        }
    });
    match code {
        7 => "Contraseña incorrecta".to_string(),
        6 => "Permiso denegado".to_string(),
        9 => "No se pudo verificar la contraseña ahora mismo".to_string(),
        10 => "Usuario desconocido".to_string(),
        11 => "Demasiados intentos; espera un momento".to_string(),
        13 => "La cuenta ha caducado".to_string(),
        _ => format!(
            "Error de autenticación ({stage}: {code}{})",
            detail.map(|d| format!(", {d}")).unwrap_or_default()
        ),
    }
}

/// Authenticate `user` against a PAM service (e.g. "login").
/// Blocking; call it from a worker thread.
pub fn authenticate(service: &str, user: &str, password: &str) -> Result<(), String> {
    let lib = unsafe { libloading::Library::new("libpam.so.0") }
        .map_err(|e| format!("No se pudo cargar libpam: {e}"))?;
    unsafe {
        let pam_start: libloading::Symbol<PamStart> = lib
            .get(b"pam_start\0")
            .map_err(|e| format!("PAM incompleto: {e}"))?;
        let pam_authenticate: libloading::Symbol<PamAuthenticate> = lib
            .get(b"pam_authenticate\0")
            .map_err(|e| format!("PAM incompleto: {e}"))?;
        let pam_acct_mgmt: libloading::Symbol<PamAcctMgmt> = lib
            .get(b"pam_acct_mgmt\0")
            .map_err(|e| format!("PAM incompleto: {e}"))?;
        let pam_end: libloading::Symbol<PamEnd> = lib
            .get(b"pam_end\0")
            .map_err(|e| format!("PAM incompleto: {e}"))?;
        let pam_strerror: Option<libloading::Symbol<PamStrerror>> = lib.get(b"pam_strerror\0").ok();

        let service_c = CString::new(service).map_err(|_| "Servicio PAM inválido".to_string())?;
        let user_c = CString::new(user).map_err(|_| "Usuario inválido".to_string())?;
        let password_c = CString::new(password)
            .map_err(|_| "La contraseña contiene un byte nulo".to_string())?;

        let data = ConvData {
            password: password_c.as_ptr(),
        };
        let conv = PamConv {
            conv: Some(conversation),
            appdata_ptr: &data as *const ConvData as *mut c_void,
        };

        let mut handle: *mut c_void = ptr::null_mut();
        let rc = pam_start(service_c.as_ptr(), user_c.as_ptr(), &conv, &mut handle);
        if rc != PAM_SUCCESS || handle.is_null() {
            return Err(format!("No se pudo iniciar PAM ({rc})"));
        }

        let auth_rc = pam_authenticate(handle, 0);
        let (result, end_status) = if auth_rc != PAM_SUCCESS {
            (
                Err(map_pam_error(
                    "auth",
                    auth_rc,
                    handle,
                    pam_strerror.as_ref(),
                )),
                auth_rc,
            )
        } else {
            let acct_rc = pam_acct_mgmt(handle, 0);
            if acct_rc == PAM_SUCCESS || acct_rc == PAM_NEW_AUTHTOK_REQD {
                (Ok(()), acct_rc)
            } else {
                (
                    Err(map_pam_error(
                        "acct",
                        acct_rc,
                        handle,
                        pam_strerror.as_ref(),
                    )),
                    acct_rc,
                )
            }
        };
        pam_end(handle, end_status);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn wrong_password_is_rejected_by_pam() {
        let user = std::env::var("USER").unwrap_or_else(|_| "fernando".to_string());
        let result = authenticate("login", &user, "definitely-not-the-password-xyz");
        assert!(result.is_err(), "wrong password must fail");
        eprintln!("pam error: {:?}", result);
    }
}
