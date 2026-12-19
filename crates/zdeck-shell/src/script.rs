//! Embedded `ZDOTDIR` bootstrap and headless-ZLE integration scripts for Zsh.
//!
//! The host starts Zsh with `ZDOTDIR` pointing at a private shim directory
//! containing the three files rendered here. The shim:
//!
//! 1. sources the user's real `.zshenv`, `.zprofile`, and `.zshrc` from their
//!    original `ZDOTDIR` (or `$HOME`), passed in [`USER_ZDOTDIR_ENV`];
//! 2. restores the user's `ZDOTDIR` before their `.zshrc` runs, so nested
//!    shells and `.zlogin` behave as without `zdeck`, and keeps the global
//!    `zshrc` from placing files such as the history in the shim directory
//!    (see [Global `zshrc`](#global-zshrc));
//! 3. installs the headless-ZLE bridge: OSC 7734 lifecycle markers, the
//!    `__zdeck_rpc` widget bound to [`crate::RPC_TRIGGER`], and two
//!    close-on-exec control FIFOs speaking the [`crate::codec`] wire format.
//!
//! # Global `zshrc`
//!
//! Zsh reads the system-wide `zshrc` right before the shim `.zshrc`, while
//! `ZDOTDIR` still names the shim directory. Apple's `/etc/zshrc` derives
//! `HISTFILE`, the `.zkbd` lookup, and `SHELL_SESSION_DIR` from `ZDOTDIR`, so
//! the history would disappear together with the shim directory. On macOS the
//! last shim file before that point therefore switches `GLOBAL_RCS` off, and
//! the shim `.zshrc` switches it back on and sources `/etc/zshrc` itself once
//! the user's `ZDOTDIR` is restored. A user who disabled `GLOBAL_RCS` gets no
//! `/etc/zshrc`, as without `zdeck`. On every platform, a `HISTFILE` that
//! still points into the shim directory moves to the user's `ZDOTDIR`.
//!
//! # Markers
//!
//! Every marker is `ESC ] 7734 ; <nonce> ; <kind> [; args] BEL`:
//!
//! | kind     | args                          | emitted by                         |
//! |----------|-------------------------------|------------------------------------|
//! | `end`    | `<seq>;<exit>;<EPOCHREALTIME>`| first `precmd` hook                |
//! | `ready`  | `<seq>`                       | `PROMPT` render                    |
//! | `accept` | (none)                        | `submit` RPC before `accept-line`  |
//! | `echoed` | (none)                        | ZLE exit, after the line is echoed |
//! | `start`  | `<seq>;<EPOCHREALTIME>`       | last `preexec` hook                |
//! | `cont`   | (none)                        | `PS2` render                       |
//!
//! The first `precmd` hook sends the `state` frame before `end`. User hooks
//! such as `direnv` run next and may change `$PATH`, the directory, or the
//! virtual environment, so the last hook sends a second `state` frame for the
//! same prompt, before `ready`, when any of those differ.
//!
//! `echoed` rides on `zle_bracketed_paste[2]`, which ZLE prints right after
//! its final redraw of the accepted line and before Zsh parses it. Everything
//! between `echoed` and the next `start`, `cont`, or `end` is therefore shell
//! diagnostics such as `parse error` or `event not found`, never the echo.
//!
//! # Typeahead
//!
//! The bridge selects a private keymap derived from `.safe` in which every
//! byte, including CR and LF, runs `.self-insert`, so input typed while a
//! command runs stays in `$BUFFER` until the host drains it with a `sync`
//! request. Bytes typed during the command pass through the cooked tty first:
//! the line discipline applies its usual edits (for example `ICRNL` and the
//! erase/kill characters), and ZLE swaps LF back to CR, so Enter is returned
//! as CR.

/// Environment variable carrying the user's original `ZDOTDIR` into the shim.
///
/// Set it to the user's `ZDOTDIR` when one was set, and remove it from the
/// child environment otherwise. The shim unsets it before any user file runs.
pub const USER_ZDOTDIR_ENV: &str = "ZDECK_USER_ZDOTDIR";

/// Maximum number of external command names reported in a `names` frame.
///
/// 16,384 typical names take roughly 200-300 KiB, well below
/// [`crate::codec::MAX_FRAME_BYTES`].
pub const MAX_COMMANDS: usize = 16_384;

/// Maximum number of names answered by one `vars` request.
///
/// Matches the host-side cap, [`zdeck_core::xray::MAX_VARS`].
pub const MAX_VARS: usize = zdeck_core::xray::MAX_VARS;

/// Environment variable that marks a hosted shell still running startup files.
///
/// The host sets it, and both shims unset it right after the user's startup
/// files. An interactive `zdeck` that finds it was started from such a file and
/// would otherwise start itself again without end.
pub const BOOTSTRAP_GUARD_ENV: &str = "ZDECK_BOOTSTRAP_GUARD";

/// Longest `$VISUAL`, `$EDITOR`, or `$MANPATH` the shell reports, in bytes.
///
/// The bridge sends an empty field for anything longer, which decodes as
/// absent, just as the decoder treats an oversized value.
const MAX_ENV_VALUE_BYTES: usize = crate::codec::MAX_ENV_VALUE_BYTES;

/// Configuration used to template the Zsh integration script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptConfig {
    /// Per-session 128-bit hex nonce for OSC 7734 markers.
    pub nonce: String,
    /// Path to the request FIFO (host writes, Zsh reads).
    pub req_fifo: String,
    /// Path to the response FIFO (Zsh writes, host reads).
    pub rsp_fifo: String,
}

/// Quotes `value` as a single Zsh word that expands to exactly `value`.
#[must_use]
pub fn zsh_quote(value: &str) -> String {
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

/// Restores the user's `ZDOTDIR` (or unsets it) from the values captured by the shim.
const RESTORE_USER_ZDOTDIR: &str = r"if (( ${__zdeck_user_zdotdir_set:-0} )); then
  ZDOTDIR=$__zdeck_user_zdotdir
else
  unset ZDOTDIR
fi
";

/// Re-captures the user's `ZDOTDIR` after a user file ran and points Zsh back at the shim.
const CAPTURE_USER_ZDOTDIR: &str = r"if (( ${+ZDOTDIR} )); then
  typeset -g __zdeck_user_zdotdir=$ZDOTDIR
  typeset -gi __zdeck_user_zdotdir_set=1
else
  typeset -g __zdeck_user_zdotdir=
  typeset -gi __zdeck_user_zdotdir_set=0
fi
ZDOTDIR=$__zdeck_shim_zdotdir
";

/// Postpones Apple's `/etc/zshrc` until the shim `.zshrc` restored `ZDOTDIR`.
///
/// Must run after the user's file, which may itself disable `GLOBAL_RCS`.
const DEFER_ETC_ZSHRC: &str = r#"if [[ "$OSTYPE" == darwin* && -r /etc/zshrc && -o interactive && -o global_rcs ]]; then
  typeset -gi __zdeck_defer_etc_zshrc=1
  unsetopt global_rcs
fi
"#;

/// Runs the postponed `/etc/zshrc` and moves a shim-local `HISTFILE` to the
/// user's `ZDOTDIR`. Needs the user's `ZDOTDIR` to be restored already.
const RUN_ETC_ZSHRC: &str = r#"if (( ${+__zdeck_defer_etc_zshrc} )); then
  unset __zdeck_defer_etc_zshrc
  setopt global_rcs
  builtin source /etc/zshrc
fi
if [[ "${HISTFILE:-}" == "${__zdeck_shim_zdotdir}"/* ]]; then
  HISTFILE="${ZDOTDIR:-$HOME}/${HISTFILE#"${__zdeck_shim_zdotdir}"/}"
fi
"#;

/// Renders the shim `.zshenv` file preserving the user's real `ZDOTDIR`.
#[must_use]
pub fn render_zshenv() -> String {
    let mut out = String::from(
        r"# zdeck shim .zshenv (generated; do not edit)
typeset -g __zdeck_shim_zdotdir=$ZDOTDIR
if (( ${+ZDECK_USER_ZDOTDIR} )); then
  typeset -g __zdeck_user_zdotdir=$ZDECK_USER_ZDOTDIR
  typeset -gi __zdeck_user_zdotdir_set=1
else
  typeset -g __zdeck_user_zdotdir=
  typeset -gi __zdeck_user_zdotdir_set=0
fi
unset ZDECK_USER_ZDOTDIR
typeset -g POWERLEVEL9K_INSTANT_PROMPT=off
typeset -g skip_global_compinit=1
",
    );
    out.push_str(RESTORE_USER_ZDOTDIR);
    out.push_str(
        r"if [[ -r ${ZDOTDIR:-$HOME}/.zshenv ]]; then
  source ${ZDOTDIR:-$HOME}/.zshenv
fi
",
    );
    out.push_str(CAPTURE_USER_ZDOTDIR);
    // A login shell still needs `GLOBAL_RCS` for `/etc/zprofile`, so its
    // `.zprofile` postpones `/etc/zshrc` instead.
    out.push_str("if [[ ! -o login ]]; then\n");
    out.push_str(DEFER_ETC_ZSHRC);
    out.push_str("fi\n");
    out
}

/// Renders the shim `.zprofile` file sourcing the user's real `.zprofile`.
#[must_use]
pub fn render_zprofile() -> String {
    let mut out = String::from("# zdeck shim .zprofile (generated; do not edit)\n");
    out.push_str(RESTORE_USER_ZDOTDIR);
    out.push_str(
        r"if [[ -r ${ZDOTDIR:-$HOME}/.zprofile ]]; then
  source ${ZDOTDIR:-$HOME}/.zprofile
fi
",
    );
    out.push_str(CAPTURE_USER_ZDOTDIR);
    out.push_str(DEFER_ETC_ZSHRC);
    out
}

/// Renders the shim `.zshrc` file sourcing the user's real `.zshrc` and installing the bridge.
#[must_use]
pub fn render_zshrc(config: &ScriptConfig) -> String {
    let mut out = String::from("# zdeck shim .zshrc (generated; do not edit)\n");
    out.push_str(RESTORE_USER_ZDOTDIR);
    out.push_str(RUN_ETC_ZSHRC);
    out.push_str(
        r"if (( ! ${+__zdeck_user_zshrc_done} )); then
  typeset -g __zdeck_user_zshrc_done=1
  if [[ -r ${ZDOTDIR:-$HOME}/.zshrc ]]; then
    source ${ZDOTDIR:-$HOME}/.zshrc
  fi
fi
",
    );
    out.push_str(
        &BRIDGE
            .replace("@NONCE@", &zsh_quote(&config.nonce))
            .replace("@REQ_FIFO@", &zsh_quote(&config.req_fifo))
            .replace("@RSP_FIFO@", &zsh_quote(&config.rsp_fifo))
            .replace("@BOOTSTRAP_GUARD@", BOOTSTRAP_GUARD_ENV)
            .replace("@MAX_COMMANDS@", &MAX_COMMANDS.to_string())
            .replace("@MAX_VARS@", &MAX_VARS.to_string())
            .replace("@MAX_ENV_VALUE_BYTES@", &MAX_ENV_VALUE_BYTES.to_string()),
    );
    out
}

/// Headless-ZLE bridge installed after the user's `.zshrc`.
const BRIDGE: &str = r#"
# ---- zdeck headless-ZLE bridge -------------------------------------------
if (( ${+__zdeck_nonce} )); then
  return 0
fi
zmodload zsh/system zsh/datetime zsh/parameter zsh/zutil zsh/zleparameter || return 0
typeset -gr __zdeck_nonce=@NONCE@
typeset -gi __zdeck_seq=0 __zdeck_names_stamp=0
typeset -gi __zdeck_last_ec=0 __zdeck_jobs=0 __zdeck_user_hooks=0
typeset -g __zdeck_names_sig= __zdeck_rid=0 __zdeck_last_ps= __zdeck_state=
typeset -ga __zdeck_ev=()
sysopen -rw -o cloexec -u __zdeck_req @REQ_FIFO@ || return 0
sysopen -rw -o cloexec -u __zdeck_rsp @RSP_FIFO@ || return 0
typeset -gr __zdeck_req __zdeck_rsp

# Emits one authenticated OSC 7734 marker on the terminal.
__zdeck_osc() {
  print -rn -- $'\e]7734;'"${__zdeck_nonce};${(j:;:)@}"$'\a'
}

# Writes one frame `<kind> <id> <n>\n` + n x `<bytelen>\n<bytes>\n` to the response FIFO.
__zdeck_send() {
  emulate -L zsh
  setopt no_multibyte
  local kind=$1 id=$2 out f
  shift 2
  out="$kind $id $#"$'\n'
  for f in "$@"; do
    out+="${#f}"$'\n'"${f}"$'\n'
  done
  print -rn -u $__zdeck_rsp -- "$out"
}

# Reads one request frame: kind in REPLY, id in __zdeck_rid, fields in reply.
__zdeck_read_req() {
  emulate -L zsh
  setopt no_multibyte
  local header len chunk field
  local -a parts
  local -i n i
  __zdeck_req_fields=()
  __zdeck_req_kind=
  IFS= read -r -t 1 -u $__zdeck_req header || return 1
  parts=(${(s: :)header})
  (( $#parts == 3 )) || return 1
  [[ $parts[2] == <-> && $parts[3] == <-> ]] || return 1
  n=$parts[3]
  for (( i = 0; i < n; i++ )); do
    IFS= read -r -t 1 -u $__zdeck_req len || return 1
    [[ $len == <-> ]] || return 1
    field=
    while (( ${#field} < len )); do
      chunk=
      sysread -t 1 -s $(( len - ${#field} )) -i $__zdeck_req chunk || return 1
      field+=$chunk
    done
    chunk=
    sysread -t 1 -s 1 -i $__zdeck_req chunk || return 1
    [[ $chunk == $'\n' ]] || return 1
    __zdeck_req_fields+=("$field")
  done
  __zdeck_req_kind=$parts[1]
  __zdeck_rid=$parts[2]
}

# Returns in REPLY the first $2 bytes of $1.
__zdeck_byte_prefix() {
  emulate -L zsh
  setopt no_multibyte
  REPLY=${1[1,$2]}
}

# Keeps __zdeck_end first and __zdeck_prompt last among the precmd hooks.
__zdeck_order_hooks() {
  precmd_functions=(__zdeck_end ${precmd_functions:#__zdeck_(end|prompt)} __zdeck_prompt)
  preexec_functions=(${preexec_functions:#__zdeck_start} __zdeck_start)
}

# Removes user ZLE hook widgets that would redraw the invisible editor.
__zdeck_strip_hooks() {
  local w
  for w in zle-line-init zle-line-finish zle-keymap-select zle-line-pre-redraw; do
    if (( ${+widgets[$w]} )); then
      zle -D $w
    fi
  done
}

# Sets __zdeck_ev to the live $VISUAL, $EDITOR, and $MANPATH. A value longer
# than @MAX_ENV_VALUE_BYTES@ bytes becomes empty, because cutting it would
# change its meaning.
__zdeck_env() {
  emulate -L zsh
  setopt no_multibyte noxtrace
  local v
  __zdeck_ev=()
  for v in "${VISUAL-}" "${EDITOR-}" "${MANPATH-}"; do
    (( ${#v} > @MAX_ENV_VALUE_BYTES@ )) && v=
    __zdeck_ev+=("$v")
  done
}

# Sends the `state` frame of the current prompt. Sends nothing when the
# directory, virtual environment, and names match the last frame of the prompt.
__zdeck_report() {
  emulate -L zsh
  setopt noxtrace
  local venv= sig state
  __zdeck_env
  # $PATH and the size of the command hash table catch PATH edits,
  # `rehash`, and binaries Zsh hashed after running them.
  sig="${(j: :)${(ok)aliases}}|${(j: :)${(ok)functions}}|${(j: :)${(ok)nameddirs}}|${#commands}|$PATH"
  sig+=$'\0'"${(pj:\0:)__zdeck_ev}"
  if [[ $sig != $__zdeck_names_sig ]]; then
    __zdeck_names_sig=$sig
    (( ++__zdeck_names_stamp ))
  fi
  if [[ -n ${VIRTUAL_ENV-} ]]; then
    venv=${VIRTUAL_ENV:t}
  elif [[ -n ${CONDA_DEFAULT_ENV-} ]]; then
    venv=$CONDA_DEFAULT_ENV
  fi
  state="$__zdeck_seq"$'\0'"$PWD"$'\0'"$venv"$'\0'"$__zdeck_names_stamp"
  [[ "$state" == "$__zdeck_state" ]] && return 0
  __zdeck_state=$state
  __zdeck_send state $__zdeck_seq "$PWD" $__zdeck_last_ec "$__zdeck_last_ps" $__zdeck_jobs "$venv" $__zdeck_names_stamp
}

__zdeck_end() {
  local -a __zdeck_st=($? $pipestatus)
  emulate -L zsh
  (( ${+@BOOTSTRAP_GUARD@} )) && builtin unset @BOOTSTRAP_GUARD@
  local -i ec=${__zdeck_st[1]}
  (( ++__zdeck_seq ))
  __zdeck_last_ec=$ec
  __zdeck_last_ps=${(j: :)__zdeck_st[2,-1]}
  # Counted here, so jobs that user hooks start in the background stay out.
  __zdeck_jobs=${#jobstates}
  # Also counted here, because a hook may remove itself while it runs.
  __zdeck_user_hooks=$(( $#precmd_functions > 2 ))
  __zdeck_report
  __zdeck_osc end $__zdeck_seq $ec $EPOCHREALTIME
  return $ec
}

__zdeck_prompt() {
  # User hooks such as direnv ran after __zdeck_end and may have changed $PATH.
  (( __zdeck_user_hooks )) && __zdeck_report
  PROMPT="%{"$'\e]7734;'"${__zdeck_nonce};ready;${__zdeck_seq}"$'\a'"%}"
  RPROMPT=
  RPS2=
  PS2="%{"$'\e]7734;'"${__zdeck_nonce};cont"$'\a'"%}"
  # ZLE prints this when it exits, after echoing the accepted line and before
  # Zsh parses it, so parse and history-expansion errors follow `echoed`.
  zle_bracketed_paste[2]=$'\e[?2004l\e]7734;'"${__zdeck_nonce};echoed"$'\a'
  # Spelling correction would block on a `[nyae]` prompt before `preexec`.
  unsetopt prompt_sp prompt_cr beep correct correct_all
  setopt prompt_percent
  KEYTIMEOUT=1
  __zdeck_strip_hooks
  bindkey -A __zdeck main
  # ZLE's single-line mode can omit a zero-width prompt when the terminal
  # lacks cursor movement. Send the ready marker once outside PROMPT.
  if ! zmodload zsh/terminfo 2>/dev/null || [[ -z ${terminfo[cuu1]-} ]]; then
    PROMPT=
    __zdeck_osc ready $__zdeck_seq
  fi
}

__zdeck_start() {
  __zdeck_order_hooks
  __zdeck_osc start $__zdeck_seq $EPOCHREALTIME
}

# compadd wrapper active only while __zdeck_complete runs: records each match,
# its -d display string, the current tag, and the suffix, then adds it for real.
__zdeck_compadd() {
  local -A apre hpre dscrs suf wdir _oad
  local -a isfile expl rawq __zdeck_unused
  zparseopts -E -a __zdeck_unused P:=apre p:=hpre d:=dscrs S:=suf W:=wdir X+:=expl \
    O:=_oad A:=_oad D:=_oad f=isfile i: s: I: x: r: R: F: M+: E: q e Q=rawq n U C \
    J: V: a l k o:: 1 2
  if (( $#_oad )); then
    builtin compadd "$@"
    return
  fi
  local -a __hits __dscr
  if (( ${+dscrs[-d]} )); then
    __dscr=("${(@P)dscrs[-d]}")
  fi
  builtin compadd -A __hits -D __dscr "$@"
  local h s path_ i sq="'" sqesc="'\\''"
  for (( i = 1; i <= $#__hits; i++ )); do
    h=${__hits[i]}
    (( ${+__zdeck_cseen[$h]} )) && continue
    (( $#__zdeck_cw >= 1000 )) && break
    __zdeck_cseen[$h]=1
    s=' '
    if (( ${+suf[-S]} )); then
      s=${suf[-S]}
    elif (( $#isfile )); then
      path_=${hpre[-p]-}$h
      if [[ -n ${wdir[-W]-} && ${wdir[-W]} != '('* ]]; then
        path_=${wdir[-W]%/}/$path_
      fi
      [[ -d $path_ ]] && s=/
    fi
    __zdeck_cw+=("$h")
    # Without a -d label the match is quoted for insertion (`\[`, `my\ file`),
    # so send the plain name as the label the menu shows. A -Q match is
    # inserted exactly as given, so it is its own label. Inside single quotes
    # a backslash is literal and only `'` is written as `'\''`.
    if (( $#rawq )); then
      __zdeck_cd+=("${__dscr[i]-}")
    elif [[ ${compstate[quote]-} == \' ]]; then
      __zdeck_cd+=("${__dscr[i]:-${h//$sqesc/$sq}}")
    else
      __zdeck_cd+=("${__dscr[i]:-${(Q)h}}")
    fi
    __zdeck_ct+=("${curtag-}")
    __zdeck_cs+=("$s")
  done
  builtin compadd "$@"
}

__zdeck_complete_fn() {
  _main_complete
  compstate[insert]=
  compstate[list]=
  return 0
}

__zdeck_complete() {
  if (( ! ${+functions[_main_complete]} )); then
    autoload -Uz compinit && compinit -i -D
  fi
  local buf=$1 cur=$2 prefix
  local had_compadd=${+functions[compadd]} saved_compadd=${functions[compadd]-}
  local -a out
  local -i i
  __zdeck_byte_prefix "$buf" "$cur"
  prefix=$REPLY
  typeset -ga __zdeck_cw=() __zdeck_cd=() __zdeck_ct=() __zdeck_cs=()
  typeset -gA __zdeck_cseen=()
  BUFFER=$buf
  CURSOR=${#prefix}
  functions[compadd]='__zdeck_compadd "$@"'
  {
    zle __zdeck_complete_widget
  } always {
    if (( had_compadd )); then
      functions[compadd]=$saved_compadd
    else
      unfunction compadd
    fi
  }
  BUFFER=
  CURSOR=0
  for (( i = 1; i <= $#__zdeck_cw; i++ )); do
    out+=("${__zdeck_cw[i]}" "${__zdeck_cd[i]}" "${__zdeck_ct[i]}" "${__zdeck_cs[i]}")
  done
  unset __zdeck_cw __zdeck_cd __zdeck_ct __zdeck_cs __zdeck_cseen
  __zdeck_send candidates $__zdeck_rid "${out[@]}"
}

__zdeck_names() {
  emulate -L zsh
  local -a a f b d av cm
  local k
  a=(${(k)aliases})
  for k in $a; do
    av+=("${k}=${aliases[$k]}")
  done
  f=(${${(k)functions}:#__zdeck_*})
  b=(${(k)builtins})
  d=(${(k)nameddirs})
  # External commands from the in-memory hash table, capped by array slicing.
  cm=(${(ko)commands})
  cm=(${cm[1,@MAX_COMMANDS@]})
  __zdeck_env
  __zdeck_send names 0 "${(pj:\0:)a}" "${(pj:\0:)f}" "${(pj:\0:)b}" "${(pj:\0:)d}" "${(pj:\0:)av}" "${(pj:\0:)cm}" "$PATH" "${__zdeck_ev[@]}"
}

# Sends the last $1 history events, oldest first, NUL-separated.
__zdeck_history() {
  emulate -L zsh
  local lim=$1 k
  local -a keys out
  [[ $lim == <-> ]] || lim=0
  (( ${#lim} > 9 )) && lim=999999999
  keys=(${(onk)history})
  if (( lim < $#keys )); then
    keys=(${keys[$#keys-lim+1,-1]})
  fi
  for k in $keys; do
    out+=("${history[$k]}")
  done
  __zdeck_send history 0 "${(pj:\0:)out}"
}

# Reports whether each requested variable is set, empty, or unset, at most
# @MAX_VARS@ names. Names are validated as identifiers first; nothing is
# evaluated and no value ever leaves the shell. Locals carry the __zdeck_
# prefix so they cannot shadow the user's variables.
__zdeck_vars() {
  emulate -L zsh
  setopt localoptions noxtrace extended_glob
  local __zdeck_vn __zdeck_vtype
  local -a __zdeck_vout
  for __zdeck_vn in ${(s: :)1}; do
    (( $#__zdeck_vout >= @MAX_VARS@ )) && break
    [[ $__zdeck_vn == [A-Za-z_][A-Za-z0-9_]# ]] || continue
    [[ $__zdeck_vn == __zdeck_* ]] && continue
    if (( ! ${+parameters[$__zdeck_vn]} )); then
      __zdeck_vout+=("$__zdeck_vn=unset")
    else
      __zdeck_vtype=${parameters[$__zdeck_vn]-}
      if [[ $__zdeck_vtype == *special* ]]; then
        __zdeck_vout+=("$__zdeck_vn=set")
      elif [[ -z ${(P)__zdeck_vn} ]]; then
        __zdeck_vout+=("$__zdeck_vn=empty")
      else
        __zdeck_vout+=("$__zdeck_vn=set")
      fi
    fi
  done
  __zdeck_send vars $__zdeck_rid "${(pj:\n:)__zdeck_vout}"
}

__zdeck_rpc() {
  emulate -L zsh
  setopt localoptions noxtrace
  local __zdeck_req_kind __zdeck_tb
  local -a __zdeck_req_fields
  __zdeck_read_req || return 0
  case $__zdeck_req_kind in
    sync)
      __zdeck_tb=$BUFFER
      BUFFER=
      CURSOR=0
      __zdeck_send sync $__zdeck_rid "$__zdeck_tb"
      ;;
    submit)
      BUFFER=${__zdeck_req_fields[1]-}
      CURSOR=${#BUFFER}
      __zdeck_osc accept
      zle .accept-line
      ;;
    complete)
      (( $#__zdeck_req_fields == 2 )) || return 0
      [[ ${__zdeck_req_fields[2]} == <-> ]] || return 0
      __zdeck_complete "${__zdeck_req_fields[1]}" "${__zdeck_req_fields[2]}"
      ;;
    names)
      __zdeck_names
      ;;
    history)
      __zdeck_history "${__zdeck_req_fields[1]-}"
      ;;
    abort)
      zle send-break
      ;;
    vars)
      __zdeck_vars "${__zdeck_req_fields[1]-}"
      ;;
  esac
  return 0
}

zle -N __zdeck_rpc
zle -C __zdeck_complete_widget complete-word __zdeck_complete_fn
# Every byte self-inserts verbatim (newlines too), so typeahead typed while a
# command runs stays in $BUFFER until the host collects it with `sync`.
bindkey -N __zdeck .safe
bindkey -M __zdeck -R '^@-^?' .self-insert
bindkey -M __zdeck -R '\M-^@-\M-^?' .self-insert
bindkey -M __zdeck '^[[7734~' __zdeck_rpc
bindkey -A __zdeck main
KEYTIMEOUT=1
__zdeck_order_hooks
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ScriptConfig {
        ScriptConfig {
            nonce: "0123456789abcdef0123456789abcdef".to_owned(),
            req_fifo: "/run/user/1000/zdeck-1-0/req".to_owned(),
            rsp_fifo: "/tmp/it's here/rsp".to_owned(),
        }
    }

    #[test]
    fn quote_escapes_single_quotes() {
        assert_eq!(zsh_quote("plain"), "'plain'");
        assert_eq!(zsh_quote("it's"), "'it'\\''s'");
        assert_eq!(zsh_quote(""), "''");
    }

    #[test]
    fn zshrc_templates_nonce_and_quoted_fifos() {
        let rc = render_zshrc(&config());
        assert!(rc.contains("typeset -gr __zdeck_nonce='0123456789abcdef0123456789abcdef'"));
        assert!(
            rc.contains("sysopen -rw -o cloexec -u __zdeck_req '/run/user/1000/zdeck-1-0/req'")
        );
        assert!(rc.contains(r"sysopen -rw -o cloexec -u __zdeck_rsp '/tmp/it'\''s here/rsp'"));
        assert!(!rc.contains("@NONCE@"));
        assert!(!rc.contains("@REQ_FIFO@"));
        assert!(!rc.contains("@RSP_FIFO@"));
    }

    #[test]
    fn nonce_is_never_exported() {
        let rc = render_zshrc(&config());
        assert!(!rc.contains("export"));
        assert!(!render_zshenv().contains("export"));
    }

    #[test]
    fn zshenv_sources_user_file_and_returns_to_shim() {
        let env = render_zshenv();
        assert!(env.contains(USER_ZDOTDIR_ENV));
        assert!(env.contains("POWERLEVEL9K_INSTANT_PROMPT=off"));
        let source = env.find("source ${ZDOTDIR:-$HOME}/.zshenv");
        let back = env.rfind("ZDOTDIR=$__zdeck_shim_zdotdir");
        assert!(matches!((source, back), (Some(s), Some(b)) if s < b));
    }

    #[test]
    fn prompt_disables_correction_and_emits_echoed_marker() {
        let rc = render_zshrc(&config());
        assert!(rc.contains("unsetopt prompt_sp prompt_cr beep correct correct_all"));
        assert!(rc.contains(
            r#"zle_bracketed_paste[2]=$'\e[?2004l\e]7734;'"${__zdeck_nonce};echoed"$'\a'"#
        ));
    }

    #[test]
    fn rpc_handles_history_requests() {
        let rc = render_zshrc(&config());
        assert!(rc.contains("__zdeck_history \"${__zdeck_req_fields[1]-}\""));
        assert!(rc.contains(r#"__zdeck_send history 0 "${(pj:\0:)out}""#));
    }

    #[test]
    fn names_reports_capped_commands_and_stamps_path() {
        let rc = render_zshrc(&config());
        assert!(rc.contains("cm=(${(ko)commands})"));
        assert!(rc.contains(&format!("cm=(${{cm[1,{MAX_COMMANDS}]}})")));
        assert!(rc.contains(r#""${(pj:\0:)av}" "${(pj:\0:)cm}""#));
        assert!(rc.contains("|${#commands}|$PATH\""));
        assert!(!rc.contains("@MAX_COMMANDS@"));
    }

    #[test]
    fn names_reports_bounded_editor_and_manpath_after_path() {
        let rc = render_zshrc(&config());
        assert!(rc.contains(r#""${(pj:\0:)cm}" "$PATH" "${__zdeck_ev[@]}""#));
        assert!(rc.contains(r#"in "${VISUAL-}" "${EDITOR-}" "${MANPATH-}"; do"#));
        assert!(rc.contains(&format!("(( ${{#v}} > {MAX_ENV_VALUE_BYTES} )) && v=")));
        assert!(!rc.contains("@MAX_ENV_VALUE_BYTES@"));
    }

    /// Asserts that `text` contains all `needles` in the given order.
    fn assert_in_order(text: &str, needles: &[&str]) {
        let mut from = 0;
        for needle in needles {
            let at = text
                .get(from..)
                .and_then(|tail| tail.find(needle))
                .unwrap_or_else(|| panic!("`{needle}` missing or out of order in:\n{text}"));
            from = from.saturating_add(at).saturating_add(needle.len());
        }
    }

    #[test]
    fn etc_zshrc_is_deferred_on_macos_until_zdotdir_is_restored() {
        let condition = r#"if [[ "$OSTYPE" == darwin* && -r /etc/zshrc && -o interactive && -o global_rcs ]]; then"#;
        let back = "ZDOTDIR=$__zdeck_shim_zdotdir\n";
        assert_in_order(
            &render_zshenv(),
            &[
                "source ${ZDOTDIR:-$HOME}/.zshenv",
                back,
                "if [[ ! -o login ]]; then",
                condition,
                "__zdeck_defer_etc_zshrc=1",
                "unsetopt global_rcs",
            ],
        );
        assert_in_order(
            &render_zprofile(),
            &[
                "source ${ZDOTDIR:-$HOME}/.zprofile",
                back,
                condition,
                "__zdeck_defer_etc_zshrc=1",
                "unsetopt global_rcs",
            ],
        );
        let rc = render_zshrc(&config());
        assert_in_order(
            &rc,
            &[
                "unset ZDOTDIR",
                "if (( ${+__zdeck_defer_etc_zshrc} )); then",
                "unset __zdeck_defer_etc_zshrc",
                "setopt global_rcs",
                "builtin source /etc/zshrc\n",
                r#"== "${__zdeck_shim_zdotdir}"/* ]]; then"#,
                "HISTFILE=",
                "source ${ZDOTDIR:-$HOME}/.zshrc",
            ],
        );
        assert_eq!(rc.matches("source /etc/zshrc").count(), 1);
    }

    #[test]
    fn bootstrap_guard_ends_at_first_prompt_after_all_startup_files() {
        let rc = render_zshrc(&config());
        assert_in_order(
            &rc,
            &[
                "source ${ZDOTDIR:-$HOME}/.zshrc",
                "__zdeck_end() {",
                "(( ${+ZDECK_BOOTSTRAP_GUARD} )) && builtin unset ZDECK_BOOTSTRAP_GUARD",
                "__zdeck_osc end",
            ],
        );
        for earlier in [render_zshenv(), render_zprofile()] {
            assert!(!earlier.contains(BOOTSTRAP_GUARD_ENV));
        }
    }

    #[test]
    fn vars_reports_existence_without_values() {
        let rc = render_zshrc(&config());
        assert!(rc.contains(r#"__zdeck_vars "${__zdeck_req_fields[1]-}""#));
        assert!(rc.contains("setopt localoptions noxtrace extended_glob"));
        assert!(rc.contains("[[ $__zdeck_vn == [A-Za-z_][A-Za-z0-9_]# ]] || continue"));
        assert!(rc.contains("(( ! ${+parameters[$__zdeck_vn]} ))"));
        assert!(rc.contains("[[ -z ${(P)__zdeck_vn} ]]"));
        assert!(!rc.contains("@MAX_VARS@"));
        // The handler never evaluates input.
        let start = rc.find("__zdeck_vars() {").expect("vars handler");
        let end = rc
            .get(start..)
            .and_then(|tail| tail.find("\n}\n"))
            .expect("end");
        let body = rc
            .get(start..)
            .and_then(|tail| tail.get(..end))
            .expect("body");
        assert!(!body.contains("eval"), "{body}");
    }

    #[test]
    fn zprofile_sources_user_file() {
        assert!(render_zprofile().contains("source ${ZDOTDIR:-$HOME}/.zprofile"));
    }
}
