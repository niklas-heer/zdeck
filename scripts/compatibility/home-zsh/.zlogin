# zdeck compatibility lab fixture: login shells, after .zshrc.
print -r -- "zlogin pid=$$" >> "$HOME/.lab/startup.log"
