# zdeck compatibility lab fixture: login Bash, on exit.
printf '%s pid=%s\n' bash_logout "$$" >> "$HOME/.lab/startup.log"
