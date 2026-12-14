# zdeck compatibility lab: the body of a representative custom .bashrc.
# Variants are switched by the harness through LAB_* environment variables.
lab_log() { printf '%s pid=%s\n' "$1" "$$" >> "$HOME/.lab/startup.log"; }

export LAB_PROFILE=bash
PATH="$HOME/.lab/bin:$PATH"
HISTFILE="$HOME/.lab/bash_history"
HISTCONTROL=ignoreboth
HISTSIZE=1000
shopt -s histappend checkwinsize
PS1='lab-bash \w \$ '

alias labalias='printf "%s\n" "labalias-$((40 + 2))"'
labfn() { printf '%s\n' "labfn-$(( $# + 41 ))"; }
complete -W 'alpha beta' labfn

lab_prompt_command() { LAB_PC_COUNT=$(( ${LAB_PC_COUNT:-0} + 1 )); }
PROMPT_COMMAND='lab_prompt_command'
trap 'lab_log exit-hook' EXIT

if [ -n "${LAB_HEAVY:-}" ]; then
  # Things real configs do that touch Readline and the terminal.
  printf '%s\n' "lab banner: startup output before the first prompt"
  set -o vi
  bind '"\C-xw": "printf widget-ran\n"'
  trap 'LAB_DEBUG_COUNT=$(( ${LAB_DEBUG_COUNT:-0} + 1 ))' DEBUG
  stty -ixon
  shopt -s autocd globstar
  if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
    lab_prompt_command2() { LAB_PC2_COUNT=$(( ${LAB_PC2_COUNT:-0} + 1 )); }
    PROMPT_COMMAND=(lab_prompt_command lab_prompt_command2)
  fi
fi

if [ -n "${LAB_FRAMEWORK:-}" ]; then
  . "$HOME/.lab/frameworks.bash"
fi

if [ -n "${LAB_STRICT:-}" ]; then
  # Applied last so they also govern every hook zdeck installs after this file.
  set -u -o pipefail
fi
