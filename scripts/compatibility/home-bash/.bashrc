# zdeck compatibility lab fixture: interactive Bash.
case $- in *i*) ;; *) return ;; esac
printf '%s pid=%s\n' bashrc "$$" >> "$HOME/.lab/startup.log"
. "$HOME/.lab/common.bash"
