//! Bash `--rcfile` shim rendering.

use crate::script::ScriptConfig;

/// Renders the private `bashrc` shim passed to `bash --rcfile`.
///
/// Bash ignores `--rcfile` in login mode, so `login` makes the shim source
/// the login files itself (`/etc/profile`, then the first of
/// `~/.bash_profile`, `~/.bash_login`, `~/.profile`); otherwise it sources
/// `~/.bashrc`.
///
/// The bridge hooks are not installed yet, so a session that uses this shim
/// falls back to plain passthrough after the boot timeout.
#[must_use]
pub fn render_bashrc(config: &ScriptConfig, login: bool) -> String {
    let _ = config;
    let user_rc = if login {
        "[ -r /etc/profile ] && . /etc/profile\n\
         if [ -r ~/.bash_profile ]; then . ~/.bash_profile\n\
         elif [ -r ~/.bash_login ]; then . ~/.bash_login\n\
         elif [ -r ~/.profile ]; then . ~/.profile\n\
         fi\n"
    } else {
        "[ -r ~/.bashrc ] && . ~/.bashrc\n"
    };
    format!("# zdeck shim: bash rcfile\n{user_rc}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ScriptConfig {
        ScriptConfig {
            nonce: "00112233445566778899aabbccddeeff".to_owned(),
            req_fifo: "/run/zdeck/req".to_owned(),
            rsp_fifo: "/run/zdeck/rsp".to_owned(),
        }
    }

    #[test]
    fn sources_user_or_login_files() {
        let rc = render_bashrc(&config(), false);
        assert!(rc.starts_with("# zdeck shim"));
        assert!(rc.contains("~/.bashrc"));
        let login = render_bashrc(&config(), true);
        assert!(login.contains("/etc/profile") && login.contains("~/.bash_profile"));
        assert!(!login.contains("~/.bashrc"));
    }
}
