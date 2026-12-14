# zdeck compatibility lab fixture: interactive shells.
print -r -- "zshrc pid=$$" >> "$HOME/.lab/startup.log"
source "$HOME/.lab/common.zsh"
