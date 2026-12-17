//! Bash `--rcfile` shim rendering and the Readline `bind -x` bridge.
//!
//! The host uses `bash --rcfile <shim> -i` or a one-time prompt hook for login shells. The shim:
//!
//! 1. reads the test-only tier cap [`MAX_TIER_ENV`] and removes it from the
//!    environment before any user file runs;
//! 2. sources the user's startup files (see [`render_bashrc`]);
//! 3. installs the bridge with aliases, `errexit`, `nounset`, `xtrace`, and
//!    `allexport` switched off, so hostile settings in those files cannot
//!    break it.
//!
//! # Tiers
//!
//! The shim derives its tier from `BASH_VERSINFO` without forking:
//!
//! | tier | Bash      | adds                                                     |
//! |------|-----------|----------------------------------------------------------|
//! | 1    | 3.2–4.2   | full bridge; typeahead is dropped                        |
//! | 2    | 4.3–4.4   | `READLINE_LINE` typeahead recovery and line staging      |
//! | 3    | 5.0       | `EPOCHREALTIME` timestamps                               |
//! | 4    | 5.1+      | `PROMPT_COMMAND` array chaining                          |
//!
//! # Submit
//!
//! Every tier submits the same fixed line, [`SUBMIT_LINE`]. The RPC handler
//! bound to [`crate::BASH_RPC_TRIGGER`] stores the requested text in
//! `__zdeck_cmd`, and [`crate::BASH_SUBMIT_TRIGGER`] is a macro that runs the
//! handler and then a private `accept-line`. Tier 2+ stages the fixed line
//! through `READLINE_LINE`; tier 1 types it through a private `quoted-insert`.
//! `__zdeck_pre` then emits `echoed` and `start` and restores `$?`, so the
//! user's command runs at top level through `eval`, exactly once, with no
//! `PS0` or `DEBUG` trap involved.
//!
//! # Headless keymap
//!
//! At the prompt the bridge selects the `vi-insert` keymap, which has no
//! `C-x` or Meta submaps that could start an editor or a search on stray
//! bytes. On tier 2+ every byte inserts itself literally (control bytes, CR,
//! and LF through `quoted-insert`; LF is stored as CR), so typeahead stays in
//! `READLINE_LINE` until a `sync` request collects it. On tier 1 every byte
//! is a silent no-op, so typeahead is dropped without echo.
//!
//! # Markers
//!
//! The same OSC 7734 markers as the Zsh bridge, emitted by:
//!
//! | kind     | args                    | emitted by                          |
//! |----------|-------------------------|-------------------------------------|
//! | `end`    | `<seq>;<exit>;<time>`   | `__zdeck_end`, first prompt hook    |
//! | `ready`  | `<seq>`                 | `PS1` render (also on redraws)      |
//! | `accept` | (none)                  | `submit` RPC, before `accept-line`  |
//! | `echoed` | (none)                  | `__zdeck_pre`, before the command   |
//! | `start`  | `<seq>;<time>`          | `__zdeck_pre`, right before `eval`  |
//! | `cont`   | (none)                  | `PS2` render                        |
//!
//! `<time>` is `EPOCHREALTIME` on tier 3+, else whole seconds with a
//! `.000000` fraction.

use std::fmt::Write as _;

use crate::bash::complete::COMPLETE;
use crate::script::{BOOTSTRAP_GUARD_ENV, ScriptConfig};

/// Environment variable that caps the bridge tier (`1` to `4`) for tests.
///
/// The shim reads it once, before any user file runs, and removes it from the
/// environment. A value above the tier of the running Bash has no effect.
pub const MAX_TIER_ENV: &str = "ZDECK_BASH_MAX_TIER";

/// The fixed line every submit accepts; it runs `__zdeck_cmd` at top level.
///
/// `__zdeck_post` leaves the command's own status in `$?` for every
/// `PROMPT_COMMAND` hook. `&&:` keeps a restored nonzero `$?` from tripping
/// `errexit` or the `ERR` trap a second time, `\builtin` sidesteps user aliases (the line is parsed with
/// them on), and `HISTIGNORE` keeps the line out of the history.
pub const SUBMIT_LINE: &str = r#"__zdeck_pre&&:;\builtin eval "$__zdeck_cmd";__zdeck_post&&:"#;

/// Most completion candidates one `candidates` frame reports.
pub const MAX_CANDIDATES: usize = 1000;

/// Quotes `value` as a single Bash word that expands to exactly `value`.
#[must_use]
pub fn bash_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len().saturating_add(2));
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Renders the private `bashrc` shim passed to `bash --rcfile`.
///
/// Bash ignores `--rcfile` in login mode, so `login` makes the shim source
/// the login files itself (`/etc/profile`, then the first of
/// `~/.bash_profile`, `~/.bash_login`, `~/.profile`); otherwise it sources
/// `~/.bashrc`. A system-wide `bashrc` compiled into Bash (`SYS_BASHRC`, for
/// example `/etc/bash.bashrc` on Debian and Arch) already ran before the
/// shim, exactly as without `zdeck`, so the shim never sources it again.
#[must_use]
pub fn render_bashrc(config: &ScriptConfig, login: bool) -> String {
    let user_rc = if login { LOGIN_RC } else { INTERACTIVE_RC };
    let mut out = String::from(BOOT);
    out.push_str(user_rc);
    // Grouped, so a user's `set -x` does not trace it.
    let _ = writeln!(
        out,
        "{{ \\builtin unset {BOOTSTRAP_GUARD_ENV}; }} 2>/dev/null"
    );
    out.push_str(BRIDGE);
    out.push_str(COMPLETE);
    out.push_str(INSTALL);
    if login {
        // The first PROMPT_COMMAND is already executing. Explicitly
        // establish the initial prompt before handing off to Readline.
        out.push_str("__zdeck_end && :\n__zdeck_prompt\n");
    }
    out.replace("@NONCE@", &bash_quote(&config.nonce))
        .replace("@REQ_FIFO@", &bash_quote(&config.req_fifo))
        .replace("@RSP_FIFO@", &bash_quote(&config.rsp_fifo))
        .replace(
            "@SCRATCH@",
            &bash_quote(&format!("{}.out", config.req_fifo)),
        )
        .replace("@SUBMIT_LINE@", &bash_quote(SUBMIT_LINE))
        .replace("@T1_SUBMIT_MACRO@", &tier1_submit_macro())
        .replace("@MAX_CANDIDATES@", &MAX_CANDIDATES.to_string())
        .replace("@MAX_VARS@", &crate::script::MAX_VARS.to_string())
        .replace(
            "@MAX_ENV_VALUE_BYTES@",
            &crate::codec::MAX_ENV_VALUE_BYTES.to_string(),
        )
}

/// Readline macro text that types [`SUBMIT_LINE`] on tier 1.
///
/// Every printable byte is a no-op there, so each character goes through the
/// private `quoted-insert` key `\C-_q`. The result is the body of a
/// double-quoted `bind` macro.
fn tier1_submit_macro() -> String {
    let mut out = String::from(r"\C-_r\C-_k");
    for ch in SUBMIT_LINE.chars() {
        out.push_str(r"\C-_q");
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => {
                let _ = write!(out, "{ch}");
            }
        }
    }
    out.push_str(r"\C-_a");
    out
}

/// Runs before the user's files: re-entry guard and the tier cap.
const BOOT: &str = r"# zdeck shim: bash rcfile (generated; do not edit)
if [[ -n ${__zdeck_nonce+x} ]]; then
  return 0
fi
__zdeck_cap=${ZDECK_BASH_MAX_TIER-}
unset ZDECK_BASH_MAX_TIER
";

/// Sources the user's interactive `~/.bashrc`.
const INTERACTIVE_RC: &str = r"if [ -r ~/.bashrc ]; then
  . ~/.bashrc
fi
";

/// Sources the login files Bash would read for `bash -l`.
const LOGIN_RC: &str = r"unset ZDECK_BASH_BOOT
if [ -r /etc/profile ]; then
  . /etc/profile
fi
if [ -r ~/.bash_profile ]; then
  . ~/.bash_profile
elif [ -r ~/.bash_login ]; then
  . ~/.bash_login
elif [ -r ~/.profile ]; then
  . ~/.profile
fi
";

/// Bridge functions, defined with aliases off so user aliases never apply.
const BRIDGE: &str = r#"
# ---- zdeck Readline bridge -------------------------------------------------
{ __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null
__zdeck_aliases=0
if \builtin shopt -q expand_aliases; then
  __zdeck_aliases=1
fi
\builtin shopt -u expand_aliases

__zdeck_nonce=@NONCE@
__zdeck_req_path=@REQ_FIFO@
__zdeck_rsp_path=@RSP_FIFO@
__zdeck_tmp=@SCRATCH@
__zdeck_line=@SUBMIT_LINE@
__zdeck_seq=0
__zdeck_names_stamp=0
__zdeck_names_sig=
__zdeck_names_dirty=0
__zdeck_last_ec=0
__zdeck_last_ps=
__zdeck_last_jobs=0
__zdeck_state_seq=
__zdeck_state_pwd=
__zdeck_state_venv=
__zdeck_state_stamp=
__zdeck_cmd=
__zdeck_staged=0
__zdeck_in_cmd=0
__zdeck_herr=
__zdeck_ps=()
__zdeck_rf=()
__zdeck_ev=()

__zdeck_tier=1
if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
  __zdeck_tier=4
elif (( BASH_VERSINFO[0] == 5 )); then
  __zdeck_tier=3
elif (( BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 3 )); then
  __zdeck_tier=2
fi
case $__zdeck_cap in
  [1-4])
    if (( __zdeck_cap < __zdeck_tier )); then
      __zdeck_tier=$__zdeck_cap
    fi
    ;;
esac
unset __zdeck_cap
# Bash 5.0 exits on some `eval` syntax errors, so it prechecks each line.
__zdeck_precheck=0
if (( BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] == 0 )); then
  __zdeck_precheck=1
fi
# `printf '%(%s)T'` gives whole epoch seconds without a fork on 4.2+.
__zdeck_ptime=0
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 2) )); then
  __zdeck_ptime=1
fi
__zdeck_user_vi=0
if \builtin shopt -oq vi; then
  __zdeck_user_vi=1
fi

# Saves and neutralizes errexit, nounset, xtrace, and allexport. Callers run
# `{ __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null` first so `set -x` never traces
# the nonce; __zdeck_leave restores the user's flags, xtrace last.
__zdeck_leave() {
  case $__zdeck_o in *a*) set -a ;; esac
  case $__zdeck_o in *e*) set -e ;; esac
  case $__zdeck_o in *u*) set -u ;; esac
  case $__zdeck_o in *x*) set -x ;; esac
}

# Emits one authenticated OSC 7734 marker on the terminal.
__zdeck_osc() {
  local IFS=';'
  builtin printf '\033]7734;%s;%s\007' "$__zdeck_nonce" "$*"
}

# Sets __zdeck_ts to the current time as `<secs>.<micros>`.
__zdeck_now() {
  if (( __zdeck_tier >= 3 )); then
    __zdeck_ts=${EPOCHREALTIME/,/.}
  elif (( __zdeck_ptime )); then
    builtin printf -v __zdeck_ts '%(%s)T.000000' -1
  else
    __zdeck_ts=$SECONDS.000000
  fi
}

# Writes the frame `<kind> <id> <n>` with scalar fields $3... to the
# response FIFO. LC_ALL=C makes ${#f} count bytes, not characters, and `<>`
# opens the FIFO without blocking and leaves no FD behind.
__zdeck_send() {
  local LC_ALL=C f out
  out="$1 $2 $(( $# - 2 ))"$'\n'
  shift 2
  for f in "$@"; do
    out+=${#f}$'\n'$f$'\n'
  done
  builtin printf '%s' "$out" 1<> "$__zdeck_rsp_path"
}

# Prints one field holding its arguments joined by NUL bytes.
__zdeck_put_list() {
  local LC_ALL=C n=0 x
  for x in "$@"; do
    n=$(( n + ${#x} + 1 ))
  done
  if (( n > 0 )); then
    n=$(( n - 1 ))
  fi
  builtin printf '%s\n' "$n"
  if (( $# > 0 )); then
    builtin printf '%s' "$1"
    shift
  fi
  if (( $# > 0 )); then
    builtin printf '\0%s' "$@"
  fi
  builtin printf '\n'
}

# Runs a builtin with its output in the scratch file and loads the lines
# into __zdeck_l. A file instead of $(...) avoids a fork.
__zdeck_capture() {
  local line
  __zdeck_l=()
  "$@" >| "$__zdeck_tmp" 2>/dev/null </dev/null
  while IFS= builtin read -r line || [[ -n $line ]]; do
    __zdeck_l+=("$line")
  done < "$__zdeck_tmp"
}

# Loads the scratch file into __zdeck_s without its final newline. A line
# loop, because `read -d ''` from a file hangs inside `bind -x` on Bash 4.0.
__zdeck_slurp() {
  local line
  __zdeck_s=
  while IFS= builtin read -r line || [[ -n $line ]]; do
    __zdeck_s+=$line$'\n'
  done < "$__zdeck_tmp"
  __zdeck_s=${__zdeck_s%$'\n'}
}

# Reads one request from the request FIFO on stdin: kind in __zdeck_rkind,
# id in __zdeck_rid, NUL-terminated fields in __zdeck_rf.
__zdeck_read_req() {
  local n i f
  __zdeck_rkind=
  __zdeck_rid=0
  __zdeck_rf=()
  if ! IFS=' ' builtin read -r -t 1 __zdeck_rkind __zdeck_rid n; then
    __zdeck_rkind=
    return 0
  fi
  case $__zdeck_rid$n in
    *[!0-9]*)
      __zdeck_rkind=
      return 0
      ;;
  esac
  i=0
  while (( i < n )); do
    f=
    if ! IFS= builtin read -r -d '' -t 1 f; then
      __zdeck_rkind=
      return 0
    fi
    __zdeck_rf+=("$f")
    i=$(( i + 1 ))
  done
}

# Strips the zdeck hooks, with an adjacent `;`, from every line of the
# PROMPT_COMMAND element $1 (a user may have prepended or appended to it)
# and returns the rest in __zdeck_sl, empty when nothing else is left.
__zdeck_user_part() {
  local rest=$1 line t
  __zdeck_sl=
  while [[ -n $rest ]]; do
    line=${rest%%$'\n'*}
    if [[ $line == "$rest" ]]; then
      rest=
    else
      rest=${rest#*$'\n'}
    fi
    line=${line//'__zdeck_end&&:;'/}
    line=${line//';__zdeck_end&&:'/}
    line=${line//'__zdeck_end&&:'/}
    line=${line//'__zdeck_prompt;'/}
    line=${line//';__zdeck_prompt'/}
    line=${line//'__zdeck_prompt'/}
    t=${line//[[:space:]]/}
    t=${t//;/}
    if [[ -n $t ]]; then
      __zdeck_sl+=${__zdeck_sl:+$'\n'}$line
    fi
  done
}

# Keeps __zdeck_end first and __zdeck_prompt last in PROMPT_COMMAND: as array
# elements on tier 4, else as lines of one string.
__zdeck_order_hooks() {
  local -a parts
  local e want
  for e in ${PROMPT_COMMAND[@]+"${PROMPT_COMMAND[@]}"}; do
    __zdeck_user_part "$e"
    if [[ -n $__zdeck_sl ]]; then
      parts+=("$__zdeck_sl")
    fi
  done
  if (( __zdeck_tier >= 4 )); then
    parts=('__zdeck_end&&:' ${parts[@]+"${parts[@]}"} __zdeck_prompt)
    if [[ ${#PROMPT_COMMAND[@]} != "${#parts[@]}" || "${PROMPT_COMMAND[*]}" != "${parts[*]}" ]]; then
      PROMPT_COMMAND=("${parts[@]}")
    fi
  else
    want='__zdeck_end&&:'
    for e in ${parts[@]+"${parts[@]}"}; do
      want+=$'\n'$e
    done
    want+=$'\n__zdeck_prompt'
    if [[ ${#PROMPT_COMMAND[@]} -gt 1 || "${PROMPT_COMMAND-}" != "$want" ]]; then
      unset PROMPT_COMMAND
      PROMPT_COMMAND=$want
    fi
  fi
}

# Binds the private keys and the keys that must never edit the line.
__zdeck_bind_core() {
  builtin bind 'set bind-tty-special-chars off'
  if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    builtin bind 'set enable-bracketed-paste off'
  fi
  builtin bind -m vi-insert '"\C-_q": quoted-insert'
  builtin bind -m vi-insert '"\C-_a": accept-line'
  builtin bind -m vi-insert '"\C-_k": kill-whole-line'
  builtin bind -m vi-insert -x '"\C-_r": { __zdeck_rpc; } 2>/dev/null'
  if (( __zdeck_tier >= 2 )); then
    builtin bind -m vi-insert '"\C-_s": "\C-_r\C-_a"'
    builtin bind -m vi-insert '"\C-m": "\C-_q\C-m"'
    builtin bind -m vi-insert '"\C-j": "\C-_q\C-m"'
  else
    builtin bind -m vi-insert '"\C-_s": "@T1_SUBMIT_MACRO@"'
    builtin bind -m vi-insert '"\C-m": set-mark'
    builtin bind -m vi-insert '"\C-j": set-mark'
  fi
}

# Makes every key of the vi-insert keymap inert: tier 2+ inserts each byte
# literally, tier 1 ignores it. Runs once at startup.
__zdeck_bind_all() {
  local line key i o
  builtin bind 'set convert-meta off'
  builtin bind 'set input-meta on'
  builtin bind 'set output-meta on'
  builtin bind 'set bell-style none'
  if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 3) )); then
    builtin bind 'set show-mode-in-prompt off'
  fi
  # Multi-key sequences (arrow keys, user bindings) first; single keys below
  # override their prefixes.
  : >| "$__zdeck_tmp"
  builtin bind -m vi-insert -p >> "$__zdeck_tmp" 2>/dev/null
  builtin bind -m vi-insert -s >> "$__zdeck_tmp" 2>/dev/null
  if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 3) )); then
    builtin bind -m vi-insert -X >> "$__zdeck_tmp" 2>/dev/null
  fi
  while IFS= builtin read -r line || [[ -n $line ]]; do
    case $line in
      '"\C-_'* | *': self-insert') continue ;;
      '"'*) ;;
      *) continue ;;
    esac
    key=${line#\"}
    key=${key%%\"[: ]*}
    if [[ -z $key ]]; then
      continue
    fi
    if (( __zdeck_tier >= 2 )); then
      builtin bind -m vi-insert "\"$key\": \"\\C-_q$key\"" 2>/dev/null
    else
      builtin bind -m vi-insert "\"$key\": set-mark" 2>/dev/null
    fi
  done < "$__zdeck_tmp"
  i=1
  while (( i < 256 )); do
    builtin printf -v o '%03o' "$i"
    if (( i == 31 )); then
      :
    elif (( __zdeck_tier < 2 )); then
      builtin bind -m vi-insert "\"\\$o\": set-mark"
    elif (( (i >= 32 && i < 127) || i >= 128 )); then
      builtin bind -m vi-insert "\"\\$o\": self-insert"
    else
      builtin bind -m vi-insert "\"\\$o\": \"\\C-_q\\$o\""
    fi
    i=$(( i + 1 ))
  done
  builtin bind -m vi-insert '"\C-@": set-mark'
  builtin bind -m vi-insert '"\C-_": set-mark'
  if (( __zdeck_tier >= 2 )); then
    builtin bind -m vi-insert '"\e": "\C-_q\e"'
  else
    builtin bind -m vi-insert '"\e": set-mark'
  fi
  __zdeck_bind_core
}

# Heuristic: whether a submitted line may change aliases or functions.
__zdeck_note_cmd() {
  case $1 in
    *alias* | *function* | *'()'* | *source* | *'. '* | *hash* | *enable* | *unset* | *eval*)
      __zdeck_names_dirty=1
      ;;
  esac
}

# Sends the `state` frame of the current prompt. Sends nothing when the
# directory, virtual environment, and names match the last frame of the prompt.
__zdeck_report() {
  local venv= sig
  # Listing aliases or functions here would cost a scratch-file round trip
  # per prompt (and BASH_ALIASES hangs Bash 4.0), so $PATH, the reported
  # variables, and the submitted-line heuristic in __zdeck_note_cmd decide.
  __zdeck_env
  sig=$PATH$'\n'${__zdeck_ev[0]}$'\n'${__zdeck_ev[1]}$'\n'${__zdeck_ev[2]}
  if [[ $sig != "$__zdeck_names_sig" || $__zdeck_names_dirty == 1 ]]; then
    __zdeck_names_sig=$sig
    __zdeck_names_dirty=0
    __zdeck_names_stamp=$(( __zdeck_names_stamp + 1 ))
  fi
  if [[ -n ${VIRTUAL_ENV-} ]]; then
    venv=${VIRTUAL_ENV##*/}
  elif [[ -n ${CONDA_DEFAULT_ENV-} ]]; then
    venv=$CONDA_DEFAULT_ENV
  fi
  if [[ $__zdeck_state_seq == "$__zdeck_seq" \
     && $__zdeck_state_pwd == "$PWD" \
     && $__zdeck_state_venv == "$venv" \
     && $__zdeck_state_stamp == "$__zdeck_names_stamp" ]]; then
    return 0
  fi
  __zdeck_state_seq=$__zdeck_seq
  __zdeck_state_pwd=$PWD
  __zdeck_state_venv=$venv
  __zdeck_state_stamp=$__zdeck_names_stamp
  __zdeck_send state "$__zdeck_seq" "$PWD" "$__zdeck_last_ec" "$__zdeck_last_ps" "$__zdeck_last_jobs" "$venv" "$__zdeck_names_stamp"
}

# Runs as the last prompt hook: reports changes from user PROMPT_COMMAND hooks,
# then installs authenticated prompts and the headless keymap.
__zdeck_prompt() {
  { __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null
  # User hooks such as direnv ran after __zdeck_end and may have changed $PATH or $PWD.
  __zdeck_report
  PS1="\\[\\e]7734;${__zdeck_nonce};ready;${__zdeck_seq}\\a\\]"
  PS2="\\[\\e]7734;${__zdeck_nonce};cont\\a\\]"
  builtin export -n PS1 PS2 __zdeck_nonce __zdeck_cmd __zdeck_req_path __zdeck_rsp_path
  case ":${HISTIGNORE-}:" in
    *':__zdeck_pre*:'*) ;;
    *) HISTIGNORE=${HISTIGNORE:+$HISTIGNORE:}'__zdeck_pre*' ;;
  esac
  set -o vi
  __zdeck_bind_core
  __zdeck_order_hooks
  __zdeck_leave
}

# Sets __zdeck_ev to the live $VISUAL, $EDITOR, and $MANPATH. A value longer
# than @MAX_ENV_VALUE_BYTES@ bytes becomes empty, because cutting it would
# change its meaning.
__zdeck_env() {
  local LC_ALL=C x
  __zdeck_ev=()
  for x in "${VISUAL-}" "${EDITOR-}" "${MANPATH-}"; do
    if (( ${#x} > @MAX_ENV_VALUE_BYTES@ )); then
      x=
    fi
    __zdeck_ev+=("$x")
  done
}

# Runs as the first prompt hook: reports the finished command.
__zdeck_end() {
  __zdeck_st=("$?" "${PIPESTATUS[@]}")
  { __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null
  local ec ps= jobs=0 i
  if (( ${#__zdeck_ps[@]} > 0 )); then
    __zdeck_st=("${__zdeck_ps[@]}")
  elif [[ $__zdeck_in_cmd == 1 && ${__zdeck_st[0]} == 0 ]]; then
    # The line was aborted before __zdeck_post ran with `$?` still 0: Bash
    # 3.2 discards the whole line on an `eval` syntax error.
    __zdeck_st=(2 2)
  fi
  __zdeck_ps=()
  ec=${__zdeck_st[0]}
  i=1
  while (( i < ${#__zdeck_st[@]} )); do
    ps+="${ps:+ }${__zdeck_st[i]}"
    i=$(( i + 1 ))
  done
  __zdeck_last_ec=$ec
  __zdeck_last_ps=$ps
  # The editing mode only reflects the user's choice after a command (pre
  # switched it back) or at boot; a bare prompt redraw keeps vi-insert.
  if [[ $__zdeck_in_cmd == 1 || $__zdeck_seq == 0 ]]; then
    __zdeck_user_vi=0
    if builtin shopt -oq vi; then
      __zdeck_user_vi=1
    fi
  fi
  __zdeck_in_cmd=0
  __zdeck_seq=$(( __zdeck_seq + 1 ))
  # Running and stopped jobs only: listing done jobs would swallow their
  # `Done` notices.
  __zdeck_capture builtin jobs -pr
  jobs=${#__zdeck_l[@]}
  __zdeck_capture builtin jobs -ps
  jobs=$(( jobs + ${#__zdeck_l[@]} ))
  __zdeck_last_jobs=$jobs
  __zdeck_report
  __zdeck_now
  __zdeck_osc end "$__zdeck_seq" "$ec" "$__zdeck_ts"
  __zdeck_leave
  return "$ec"
}

__zdeck_ret() {
  return "$1"
}

# Runs after `eval` and returns the command's status, which the appended
# assignment saved with PIPESTATUS; after a syntax error it saves `$?`.
__zdeck_post() {
  __zdeck_st=("$?")
  if (( ${#__zdeck_ps[@]} > 0 )); then
    return "${__zdeck_ps[0]}"
  fi
  # The assignment never ran, yet `eval` succeeded: interactive Bash 3.2
  # returns 0 for a line that ends inside a compound command.
  if [[ ${__zdeck_st[0]} == 0 ]]; then
    __zdeck_st=(2)
  fi
  __zdeck_ps=("${__zdeck_st[0]}" "${__zdeck_st[0]}")
  return "${__zdeck_st[0]}"
}

# Runs at top level right before `eval "$__zdeck_cmd"`.
__zdeck_pre() {
  { __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null
  __zdeck_ps=()
  if [[ $__zdeck_staged != 1 ]]; then
    __zdeck_cmd=
  fi
  __zdeck_staged=0
  __zdeck_in_cmd=1
  # Commands such as `read -e` get the user's own editing mode back.
  if (( __zdeck_user_vi )); then
    builtin bind -m vi-insert '"\C-m": accept-line'
    builtin bind -m vi-insert '"\C-j": accept-line'
  else
    set -o emacs
  fi
  __zdeck_osc echoed
  if [[ -n $__zdeck_herr ]]; then
    builtin printf '%s\n' "$__zdeck_herr" >&2
    __zdeck_herr=
  fi
  if (( __zdeck_precheck )) && [[ -n $__zdeck_cmd ]]; then
    if ! ( builtin eval "__zdeck_chk() {
$__zdeck_cmd
}" ); then
      __zdeck_cmd='__zdeck_ret 2'
    fi
  fi
  case $__zdeck_cmd in
    *[![:space:]]*)
      __zdeck_now
      __zdeck_osc start "$__zdeck_seq" "$__zdeck_ts"
      ;;
  esac
  # Saves the status and PIPESTATUS of the command's last pipeline; for an
  # empty line, the previous `$?` carries over as at a plain Bash prompt.
  __zdeck_cmd+=$'\n''__zdeck_ps=("$?" "${PIPESTATUS[@]}")'
  __zdeck_leave
  return "$__zdeck_last_ec"
}

# Stages a `submit` request: history expansion, history entry, fixed line.
__zdeck_stage() {
  local text=$1
  case $- in
    *H*)
      case $text in
        *'!'* | '^'*)
          if builtin history -p -- "$text" >| "$__zdeck_tmp" 2>/dev/null; then
            __zdeck_slurp
            text=$__zdeck_s
          else
            builtin history -p -- "$text" 2>| "$__zdeck_tmp" >/dev/null
            __zdeck_slurp
            __zdeck_herr=$__zdeck_s
            if [[ -z $__zdeck_herr ]]; then
              __zdeck_herr="bash: history expansion failed"
            fi
            builtin history -s -- "$text"
            __zdeck_cmd='__zdeck_ret 1'
            __zdeck_staged=1
            return 0
          fi
          ;;
      esac
      ;;
  esac
  __zdeck_cmd=$text
  __zdeck_staged=1
  __zdeck_note_cmd "$text"
  case $text in
    *[![:space:]]*) builtin history -s -- "$text" ;;
  esac
}

# Sends the last $1 history entries, oldest first. `history N` instead of
# `fc -l`, which hangs on Bash 4.0 when the range exceeds the list.
__zdeck_history() {
  local lim=$1 line t num rest entry= have=0 HISTTIMEFORMAT
  local -a out
  case $lim in
    '' | *[!0-9]*) lim=0 ;;
  esac
  if (( ${#lim} > 9 )); then
    lim=999999999
  fi
  if (( lim > 0 )); then
    # Lines are `%5d` + ` ` (or `*` when edited) + ` ` + text; continuation
    # lines of multi-line entries follow verbatim.
    __zdeck_capture builtin history "$lim"
    for line in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
      t=${line#"${line%%[! ]*}"}
      num=${t%%[!0-9]*}
      rest=${t#"$num"}
      if [[ -n $num ]] && [[ $rest == '  '* || $rest == '* '* ]]; then
        if (( have )); then
          out+=("$entry")
        fi
        entry=${rest:2}
        have=1
      elif (( have )); then
        entry+=$'\n'$line
      fi
    done
    if (( have )); then
      out+=("$entry")
    fi
  fi
  {
    builtin printf 'history 0 1\n'
    __zdeck_put_list ${out[@]+"${out[@]}"}
  } 1<> "$__zdeck_rsp_path"
}

__zdeck_alias_cb() {
  __zdeck_an+=("${1%%=*}")
  __zdeck_av+=("$1")
}

# Sends aliases, functions, builtins, alias bodies, $PATH, and the editor
# variables. $PATH travels in the `commands` field, so the plain `path` field
# before the editor variables stays empty.
__zdeck_names() {
  local -a f b
  local x all
  __zdeck_an=()
  __zdeck_av=()
  builtin alias -p >| "$__zdeck_tmp" 2>/dev/null
  __zdeck_slurp
  all=$__zdeck_s
  if [[ -n $all ]]; then
    # `alias -p` prints `alias name='body'` lines with Bash's own quoting.
    all=$'\n'$all
    all=${all//$'\n'alias /$'\n'__zdeck_alias_cb }
    builtin eval "$all"
  fi
  __zdeck_capture builtin compgen -A function
  for x in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    case $x in
      __zdeck_*) ;;
      *) f+=("$x") ;;
    esac
  done
  __zdeck_capture builtin compgen -b
  b=(${__zdeck_l[@]+"${__zdeck_l[@]}"})
  __zdeck_env
  {
    builtin printf 'names 0 10\n'
    __zdeck_put_list ${__zdeck_an[@]+"${__zdeck_an[@]}"}
    __zdeck_put_list ${f[@]+"${f[@]}"}
    __zdeck_put_list ${b[@]+"${b[@]}"}
    __zdeck_put_list
    __zdeck_put_list ${__zdeck_av[@]+"${__zdeck_av[@]}"}
    __zdeck_put_list "@PATH@:$PATH"
    __zdeck_put_list
    for x in "${__zdeck_ev[@]}"; do
      __zdeck_put_list "$x"
    done
  } 1<> "$__zdeck_rsp_path"
  __zdeck_an=()
  __zdeck_av=()
}

# Reports whether each requested variable is set, empty, or unset, at most
# @MAX_VARS@ names. Names are validated as identifiers first; nothing is
# evaluated and no value ever leaves the shell. Bash 3.2 has neither
# `[[ -v ]]` nor namerefs, so indirect expansion does the work: `${!n+x}` is
# non-empty only when the variable is set, and `${!n}` is empty only when its
# value is. The letter lists avoid locale-dependent ranges, and the locals
# carry the __zdeck_ prefix so they cannot shadow the user's variables.
__zdeck_vars() {
  local __zdeck_vrest=$1 __zdeck_vn __zdeck_vout= __zdeck_vc=0
  while [[ -n $__zdeck_vrest ]]; do
    __zdeck_vn=${__zdeck_vrest%% *}
    if [[ $__zdeck_vn == "$__zdeck_vrest" ]]; then
      __zdeck_vrest=
    else
      __zdeck_vrest=${__zdeck_vrest#* }
    fi
    case $__zdeck_vn in
      '' | [!ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_]* | *[!ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_]*)
        continue
        ;;
    esac
    if (( __zdeck_vc >= @MAX_VARS@ )); then
      break
    fi
    __zdeck_vc=$(( __zdeck_vc + 1 ))
    if [[ -z ${!__zdeck_vn+x} ]]; then
      __zdeck_vout+=$__zdeck_vn=unset$'\n'
    elif [[ -z ${!__zdeck_vn} ]]; then
      __zdeck_vout+=$__zdeck_vn=empty$'\n'
    else
      __zdeck_vout+=$__zdeck_vn=set$'\n'
    fi
  done
  __zdeck_send vars "$__zdeck_rid" "${__zdeck_vout%$'\n'}"
}

# bind -x handler for the RPC trigger. The request FIFO is open only while
# __zdeck_read_req runs, so nothing started below inherits it.
__zdeck_rpc() {
  { __zdeck_o=$-; set +xeua; builtin export -n __zdeck_o; } 2>/dev/null
  local __zdeck_tb
  __zdeck_read_req 0<> "$__zdeck_req_path"
  case $__zdeck_rkind in
    sync)
      __zdeck_tb=
      if (( __zdeck_tier >= 2 )); then
        __zdeck_tb=$READLINE_LINE
        READLINE_LINE=
        READLINE_POINT=0
      fi
      __zdeck_send sync "$__zdeck_rid" "$__zdeck_tb"
      ;;
    submit)
      __zdeck_stage "${__zdeck_rf[0]-}"
      __zdeck_osc accept
      if (( __zdeck_tier >= 2 )); then
        READLINE_LINE=$__zdeck_line
        READLINE_POINT=${#READLINE_LINE}
      fi
      ;;
    complete)
      if (( ${#__zdeck_rf[@]} == 2 )); then
        case ${__zdeck_rf[1]} in
          '' | *[!0-9]*) ;;
          *) __zdeck_complete "${__zdeck_rf[0]}" "${__zdeck_rf[1]}" ;;
        esac
      fi
      ;;
    names)
      __zdeck_names
      ;;
    history)
      __zdeck_history "${__zdeck_rf[0]-}"
      ;;
    vars)
      __zdeck_vars "${__zdeck_rf[0]-}"
      ;;
    *)
      # A failed or unknown request must never let a pending submit macro
      # accept typeahead.
      if (( __zdeck_tier >= 2 )); then
        READLINE_LINE=
        READLINE_POINT=0
      fi
      ;;
  esac
  __zdeck_rf=()
  __zdeck_leave
}
"#;

/// Installs keymap, hooks, and history filtering, then restores the user's
/// alias expansion and shell options.
const INSTALL: &str = r"
__zdeck_bind_all
__zdeck_order_hooks
HISTIGNORE=${HISTIGNORE:+$HISTIGNORE:}'__zdeck_pre*'
builtin export -n PS1 PS2 PS0 __zdeck_nonce __zdeck_cmd __zdeck_req_path __zdeck_rsp_path 2>/dev/null
if (( __zdeck_aliases )); then
  \builtin shopt -s expand_aliases
fi
unset __zdeck_aliases
__zdeck_leave
:
";

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ScriptConfig {
        ScriptConfig {
            nonce: "00112233445566778899aabbccddeeff".to_owned(),
            req_fifo: "/run/zdeck/req".to_owned(),
            rsp_fifo: "/tmp/it's here/rsp".to_owned(),
        }
    }

    #[test]
    fn sources_user_or_login_files() {
        let rc = render_bashrc(&config(), false);
        assert!(rc.starts_with("# zdeck shim"));
        assert!(rc.contains("~/.bashrc"));
        assert!(!rc.contains("bash.bashrc"));
        let login = render_bashrc(&config(), true);
        assert!(login.contains("/etc/profile") && login.contains("~/.bash_profile"));
        assert!(!login.contains("~/.bashrc"));
    }

    #[test]
    fn templates_nonce_and_quoted_paths() {
        let rc = render_bashrc(&config(), false);
        assert!(rc.contains("__zdeck_nonce='00112233445566778899aabbccddeeff'"));
        assert!(rc.contains("__zdeck_req_path='/run/zdeck/req'"));
        assert!(rc.contains(r"__zdeck_rsp_path='/tmp/it'\''s here/rsp'"));
        assert!(rc.contains("__zdeck_tmp='/run/zdeck/req.out'"));
        for placeholder in [
            "@NONCE@",
            "@REQ_FIFO@",
            "@RSP_FIFO@",
            "@SCRATCH@",
            "@SUBMIT_LINE@",
            "@T1_SUBMIT_MACRO@",
            "@MAX_CANDIDATES@",
            "@MAX_VARS@",
            "@MAX_ENV_VALUE_BYTES@",
        ] {
            assert!(!rc.contains(placeholder), "{placeholder} left in shim");
        }
    }

    #[test]
    fn user_files_run_before_the_bridge() {
        let rc = render_bashrc(&config(), false);
        let user = rc.find(". ~/.bashrc");
        let bridge = rc.find("__zdeck_nonce='");
        assert!(matches!((user, bridge), (Some(u), Some(b)) if u < b));
        // The tier cap leaves the environment before user files run.
        let unset = rc.find("unset ZDECK_BASH_MAX_TIER");
        assert!(matches!((unset, user), (Some(s), Some(u)) if s < u));
    }

    #[test]
    fn bootstrap_guard_ends_right_after_the_user_files() {
        for (login, last_user_file) in [(false, ". ~/.bashrc"), (true, ". ~/.profile")] {
            let rc = render_bashrc(&config(), login);
            let user = rc.find(last_user_file);
            let unset = rc.find("builtin unset ZDECK_BOOTSTRAP_GUARD;");
            let bridge = rc.find("zdeck Readline bridge");
            assert!(
                matches!((user, unset, bridge), (Some(u), Some(g), Some(b)) if u < g && g < b),
                "{rc}"
            );
        }
    }

    #[test]
    fn nonce_is_never_exported() {
        let rc = render_bashrc(&config(), false);
        assert!(!rc.contains("export __zdeck"));
        assert!(!rc.contains("declare -x"));
        assert!(rc.contains("export -n PS1 PS2"));
    }

    #[test]
    fn fifos_are_opened_per_use_without_exec() {
        let rc = render_bashrc(&config(), false);
        assert!(!rc.contains("exec "));
        assert!(rc.contains(r#"0<> "$__zdeck_req_path""#));
        assert!(rc.contains(r#"1<> "$__zdeck_rsp_path""#));
    }

    #[test]
    fn tier1_macro_quotes_every_character() {
        let macro_text = tier1_submit_macro();
        assert!(macro_text.starts_with(r"\C-_r\C-_k\C-_q_\C-_q_"));
        assert!(macro_text.ends_with(r"\C-_q&\C-_q:\C-_a"));
        assert!(macro_text.contains(r"\C-_q\\\C-_qb"));
        assert_eq!(
            macro_text.matches(r"\C-_q").count(),
            SUBMIT_LINE.chars().count()
        );
    }

    #[test]
    fn vars_uses_portable_indirect_expansion() {
        let rc = render_bashrc(&config(), false);
        assert!(rc.contains(r#"__zdeck_vars "${__zdeck_rf[0]-}""#));
        assert!(rc.contains("[[ -z ${!__zdeck_vn+x} ]]"));
        assert!(rc.contains("[[ -z ${!__zdeck_vn} ]]"));
        let start = rc.find("__zdeck_vars() {").expect("vars handler");
        let body = rc
            .get(start..)
            .and_then(|tail| tail.find("\n}\n").and_then(|end| tail.get(..end)))
            .expect("body");
        // Bash 3.2 lacks `[[ -v ]]`, and nothing may be evaluated.
        assert!(!body.contains("eval"), "{body}");
        assert!(!body.contains("-v "), "{body}");
    }

    #[test]
    fn bash_quote_escapes_single_quotes() {
        assert_eq!(bash_quote("plain"), "'plain'");
        assert_eq!(bash_quote("it's"), "'it'\\''s'");
        assert_eq!(bash_quote(""), "''");
    }
}
