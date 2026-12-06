//! Bash programmable-completion capture (`complete -p` / `compgen`).
//!
//! [`COMPLETE`] holds the Bash functions behind the `complete` RPC. Given the
//! buffer and a byte offset, `__zdeck_complete`:
//!
//! 1. splits the text before the cursor on blanks and finds the start of the
//!    current simple command (after `|`, `;`, `&&`, `then`, leading
//!    assignments, and similar);
//! 2. in command position, lists aliases, builtins, reserved words,
//!    functions, and (for a non-empty word) `compgen -c` commands, each with
//!    its own tag, or files when the word contains `/`;
//! 3. otherwise looks up `complete -p` for the command (then its basename,
//!    then the `-D` default on Bash 4.1+, retrying after a loader returns
//!    124), calls a `-F` function with `COMP_LINE`, `COMP_POINT`,
//!    `COMP_WORDS`, and `COMP_CWORD` set, runs a `-C` command, and feeds the
//!    remaining actions to `compgen`; with no compspec it completes files.
//!
//! Directories get a `/` suffix, `-o nospace` and words ending in `=` or `/`
//! get none, and everything else a space. At most
//! [`super::script::MAX_CANDIDATES`] unique candidates are reported. The
//! request FIFO is already closed when a completion function runs, and the
//! function's own stdin, stdout, and stderr are `/dev/null`.

/// Completion functions appended to the bridge script.
pub const COMPLETE: &str = r#"
# Returns in __zdeck_bp the first $2 bytes of $1.
__zdeck_byte_prefix() {
  local LC_ALL=C
  __zdeck_bp=${1:0:$2}
}

# Splits $1 on blanks, without globbing, into __zdeck_words.
__zdeck_split() {
  local IFS=$' \t\n' f=0
  case $- in *f*) f=1 ;; esac
  set -f
  __zdeck_words=($1)
  if (( ! f )); then
    set +f
  fi
}

# Adds candidate $1 with tag $2 and suffix $3 unless seen or the cap is hit.
__zdeck_cand() {
  if (( __zdeck_cn >= @MAX_CANDIDATES@ )) || [[ -z $1 ]]; then
    return 0
  fi
  case $__zdeck_cseen in
    *$'\n'"$1"$'\n'*) return 0 ;;
  esac
  __zdeck_cseen+=$1$'\n'
  __zdeck_cout+=("$1" "" "$2" "$3")
  __zdeck_cn=$(( __zdeck_cn + 1 ))
}

# Adds the words in __zdeck_l: $1 = nospace, $2 = tag for non-directories.
__zdeck_cand_words() {
  local w p tag suf
  for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    p=$w
    case $p in
      '~' | '~/'*) p=$HOME${p:1} ;;
    esac
    if [[ -d $p ]]; then
      __zdeck_cand "$w" directories /
      continue
    fi
    tag=$2
    case $w in
      -*) tag=options ;;
    esac
    suf=' '
    if (( $1 )); then
      suf=
    fi
    case $w in
      *= | */ | *' ') suf= ;;
    esac
    __zdeck_cand "$w" "$tag" "$suf"
  done
}

# Loads the compspec printed by `complete -p $@` into __zdeck_spec.
__zdeck_compspec() {
  local line=
  __zdeck_spec=()
  if ! builtin complete -p "$@" >| "$__zdeck_tmp" 2>/dev/null; then
    return 1
  fi
  IFS= builtin read -r line < "$__zdeck_tmp" || :
  case $line in
    'complete '*) ;;
    *) return 1 ;;
  esac
  local f=0
  case $- in *f*) f=1 ;; esac
  set -f
  # `complete -p` prints a command line with Bash's own quoting.
  builtin eval "__zdeck_spec=($line)"
  if (( ! f )); then
    set +f
  fi
  return 0
}

# Runs a `-C` completion command with the COMP_ variables exported.
__zdeck_ccmd() {
  export COMP_LINE COMP_POINT COMP_KEY COMP_TYPE
  builtin eval "$1"' "$2" "$3" "$4"' </dev/null >| "$__zdeck_tmp" 2>/dev/null
}

# Runs the compspec in __zdeck_spec; returns 124 when a -F function asks
# for a retry (a completion loader just defined the real compspec).
__zdeck_run_spec() {
  local i=1 n=${#__zdeck_spec[@]} w func= ccmd= nospace=0 files=0 dflt=0 dirs=0 rc=0 line
  local -a cg
  __zdeck_spec_ran=1
  while (( i < n )); do
    w=${__zdeck_spec[i]}
    case $w in
      -F) i=$(( i + 1 )); func=${__zdeck_spec[i]} ;;
      -C) i=$(( i + 1 )); ccmd=${__zdeck_spec[i]} ;;
      -o)
        i=$(( i + 1 ))
        case ${__zdeck_spec[i]} in
          nospace) nospace=1 ;;
          filenames) files=1 ;;
          default | bashdefault) dflt=1 ;;
          dirnames) dirs=1 ;;
          plusdirs) cg+=(-o plusdirs) ;;
        esac
        ;;
      -A | -G | -W | -X | -P | -S)
        i=$(( i + 1 ))
        cg+=("$w" "${__zdeck_spec[i]}")
        ;;
      -[abcdefgjksuv]) cg+=("$w") ;;
      -*) ;;
      *) break ;;
    esac
    i=$(( i + 1 ))
  done
  if [[ -n $func ]]; then
    COMPREPLY=()
    "$func" "${COMP_WORDS[0]}" "$__zdeck_cur" "$__zdeck_prev" </dev/null >/dev/null 2>&1 && rc=0 || rc=$?
    if (( rc == 124 )); then
      return 124
    fi
    __zdeck_l=(${COMPREPLY[@]+"${COMPREPLY[@]}"})
    __zdeck_cand_words "$nospace" ""
  fi
  if [[ -n $ccmd ]]; then
    __zdeck_ccmd "$ccmd" "${COMP_WORDS[0]}" "$__zdeck_cur" "$__zdeck_prev"
    __zdeck_l=()
    while IFS= builtin read -r line || [[ -n $line ]]; do
      __zdeck_l+=("$line")
    done < "$__zdeck_tmp"
    __zdeck_cand_words "$nospace" ""
  fi
  if (( ${#cg[@]} > 0 )); then
    __zdeck_capture builtin compgen "${cg[@]}" -- "$__zdeck_cur"
    __zdeck_cand_words "$nospace" ""
  fi
  if (( dirs && __zdeck_cn == 0 )); then
    __zdeck_capture builtin compgen -d -- "$__zdeck_cur"
    __zdeck_cand_words "$nospace" files
  fi
  if (( dflt && __zdeck_cn == 0 )); then
    __zdeck_capture builtin compgen -f -- "$__zdeck_cur"
    __zdeck_cand_words 0 files
  fi
  return 0
}

# Command-position candidates for the word $1.
__zdeck_complete_command() {
  local cur=$1 w
  case $cur in
    */*)
      __zdeck_capture builtin compgen -f -- "$cur"
      __zdeck_cand_words 0 files
      return 0
      ;;
  esac
  __zdeck_capture builtin compgen -a -- "$cur"
  for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    __zdeck_cand "$w" aliases ' '
  done
  __zdeck_capture builtin compgen -b -- "$cur"
  for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    __zdeck_cand "$w" builtins ' '
  done
  __zdeck_capture builtin compgen -k -- "$cur"
  for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    __zdeck_cand "$w" reserved-words ' '
  done
  __zdeck_capture builtin compgen -A function -- "$cur"
  for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
    case $w in
      __zdeck_*) ;;
      _*)
        case $cur in
          _*) __zdeck_cand "$w" functions ' ' ;;
        esac
        ;;
      *) __zdeck_cand "$w" functions ' ' ;;
    esac
  done
  # `compgen -c` scans every $PATH directory; the host already has the full
  # command list, so only a typed prefix is worth the cost.
  if [[ -n $cur ]]; then
    __zdeck_capture builtin compgen -c -- "$cur"
    for w in ${__zdeck_l[@]+"${__zdeck_l[@]}"}; do
      __zdeck_cand "$w" commands ' '
    done
  fi
}

# Completes the word at byte offset $2 of $1 and sends a `candidates` frame.
__zdeck_complete() {
  local prefix n i start rc=0
  local COMP_LINE COMP_POINT COMP_CWORD COMP_KEY=9 COMP_TYPE=9
  local -a COMP_WORDS COMPREPLY
  __zdeck_cout=()
  __zdeck_cseen=$'\n'
  __zdeck_cn=0
  __zdeck_spec_ran=0
  __zdeck_byte_prefix "$1" "$2"
  prefix=$__zdeck_bp
  __zdeck_split "$prefix"
  case $prefix in
    '' | *[[:blank:]]) __zdeck_words+=("") ;;
  esac
  n=${#__zdeck_words[@]}
  # The current simple command starts after the last separator word.
  start=0
  i=0
  while (( i < n - 1 )); do
    case ${__zdeck_words[i]} in
      '|' | '||' | '&&' | ';' | '&' | '(' | '!' | '{' | then | do | else | elif | if | while | until | time)
        start=$(( i + 1 ))
        ;;
    esac
    i=$(( i + 1 ))
  done
  # Leading NAME=value assignments belong to the command that follows.
  while (( start < n - 1 )); do
    case ${__zdeck_words[start]} in
      [A-Za-z_]*=*)
        case ${__zdeck_words[start]%%=*} in
          *[!A-Za-z0-9_]*) break ;;
        esac
        start=$(( start + 1 ))
        ;;
      *) break ;;
    esac
  done
  COMP_WORDS=("${__zdeck_words[@]:start}")
  COMP_CWORD=$(( n - 1 - start ))
  COMP_LINE=$1
  COMP_POINT=${#prefix}
  __zdeck_cur=${COMP_WORDS[COMP_CWORD]}
  __zdeck_prev=
  if (( COMP_CWORD > 0 )); then
    __zdeck_prev=${COMP_WORDS[COMP_CWORD - 1]}
  fi
  if (( COMP_CWORD == 0 )); then
    __zdeck_complete_command "$__zdeck_cur"
  else
    local cmd=${COMP_WORDS[0]}
    if __zdeck_compspec -- "$cmd" || { [[ $cmd == */* ]] && __zdeck_compspec -- "${cmd##*/}"; }; then
      __zdeck_run_spec && rc=0 || rc=$?
    elif (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 1) )) && __zdeck_compspec -D; then
      __zdeck_run_spec && rc=0 || rc=$?
      if (( rc == 124 )) && __zdeck_compspec -- "$cmd"; then
        __zdeck_run_spec && rc=0 || rc=$?
      fi
    fi
    if (( ! __zdeck_spec_ran || rc == 124 )); then
      __zdeck_capture builtin compgen -f -- "$__zdeck_cur"
      __zdeck_cand_words 0 files
    fi
  fi
  __zdeck_send candidates "$__zdeck_rid" ${__zdeck_cout[@]+"${__zdeck_cout[@]}"}
  __zdeck_cout=()
  __zdeck_cseen=
  __zdeck_words=()
  __zdeck_spec=()
  __zdeck_l=()
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_never_reads_the_request_fifo() {
        assert!(!COMPLETE.contains("__zdeck_req_path"));
        assert!(COMPLETE.contains("</dev/null >/dev/null 2>&1"));
    }

    #[test]
    fn completion_caps_candidates() {
        assert!(COMPLETE.contains("(( __zdeck_cn >= @MAX_CANDIDATES@ ))"));
    }
}
