# zdeck compatibility lab fixture: login shells, on exit.
print -r -- "zlogout pid=$$" >> "$HOME/.lab/startup.log"
