# zdeck compatibility lab fixture: login shells only.
print -r -- "zprofile pid=$$" >> "$HOME/.lab/startup.log"
export LAB_ZPROFILE=1
