# zdeck compatibility lab fixture: .zshrc found through ZDOTDIR.
print -r -- "zshrc pid=$$" >> "$HOME/.lab/startup.log"
source "$HOME/.lab/common.zsh"
