# zdeck compatibility lab fixture: login Bash. Sources .bashrc like most real setups.
printf '%s pid=%s\n' bash_profile "$$" >> "$HOME/.lab/startup.log"
export LAB_PROFILE_LOGIN=1
[ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc"
