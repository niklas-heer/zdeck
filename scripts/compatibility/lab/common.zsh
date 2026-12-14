# zdeck compatibility lab: the body of a representative custom .zshrc.
# Variants are switched by the harness through LAB_* environment variables.
lab_log() { print -r -- "$1 pid=$$" >> "$HOME/.lab/startup.log" }

export LAB_PROFILE=zsh
path=("$HOME/.lab/bin" $path)
HISTFILE="$HOME/.lab/zsh_history"
HISTSIZE=1000
SAVEHIST=1000
setopt extended_history inc_append_history hist_ignore_dups interactive_comments prompt_subst
PROMPT='lab-zsh %~ %# '
RPROMPT='[%?]'

autoload -Uz compinit add-zsh-hook
if [[ -n $LAB_FRAMEWORK ]]; then
  source "$HOME/.lab/frameworks.zsh"
  lab_fw_load early
fi
# oh-my-zsh and zsh-autocomplete run their own compinit.
if [[ ,$LAB_FRAMEWORK, != *,(oh-my-zsh|zsh-autocomplete),* ]]; then
  compinit -d "$HOME/.lab/zcompdump"
fi
zstyle ':completion:*' menu select

alias labalias='print -r -- "labalias-$((40 + 2))"'
alias -g LABG='| tr a-z A-Z'
labfn() { print -r -- "labfn-$(( $# + 41 ))" }

lab_precmd() { LAB_PRECMD_COUNT=$(( ${LAB_PRECMD_COUNT:-0} + 1 )) }
lab_preexec() { LAB_PREEXEC_LAST=$1 }
lab_zshexit() { lab_log exit-hook }
add-zsh-hook precmd lab_precmd
add-zsh-hook preexec lab_preexec
add-zsh-hook zshexit lab_zshexit

if [[ -n $LAB_HEAVY ]]; then
  # Things real configs do that touch the line editor and the terminal.
  print -r -- "lab banner: startup output before the first prompt"
  bindkey -v
  KEYTIMEOUT=1
  lab-widget() { BUFFER='print -r -- widget-ran' }
  zle -N lab-widget
  bindkey '^Xw' lab-widget
  zle-line-init() { LAB_ZLE_INIT=1 }
  zle -N zle-line-init
  stty -ixon
  setopt correct auto_cd
  TRAPUSR1() { LAB_USR1=1 }
fi

if [[ -n $LAB_FRAMEWORK ]]; then
  lab_fw_load late
fi

if [[ -n $LAB_STRICT ]]; then
  # Applied last so they also govern every hook zdeck installs after this file.
  setopt nounset pipefail warn_create_global
fi
