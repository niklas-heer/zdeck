# zdeck compatibility lab fixture: read by every Zsh, interactive or not.
print -r -- "zshenv pid=$$ interactive=${${(M)-:#*i*}:+1}" >> "$HOME/.lab/startup.log"
export LAB_ZSHENV=1
