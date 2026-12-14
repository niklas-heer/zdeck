# zdeck compatibility lab fixture: moves the remaining startup files to ~/.config/zsh.
print -r -- "zshenv pid=$$ interactive=${${(M)-:#*i*}:+1}" >> "$HOME/.lab/startup.log"
export LAB_ZSHENV=1
export ZDOTDIR="$HOME/.config/zsh"
