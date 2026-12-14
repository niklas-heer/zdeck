# zdeck compatibility lab: loads the Bash frameworks named in LAB_FRAMEWORK
# (comma separated). The harness passes each script-based framework's entry
# file as LAB_FW_PATH_<NAME>, after checking that it exists. Nothing here
# reaches the network: update checks are off and the harness also runs every
# session in an empty network namespace.
IFS=, read -r -a lab_fw_requested <<< "$LAB_FRAMEWORK"

lab_fw_has() { local fw; for fw in "${lab_fw_requested[@]}"; do [ "$fw" = "$1" ] && return 0; done; return 1; }

# bash-preexec must load before anything that relies on it (atuin).
if lab_fw_has bash-preexec; then
  . "$LAB_FW_PATH_BASH_PREEXEC" || lab_log "framework-error bash-preexec"
fi
for lab_fw in "${lab_fw_requested[@]}"; do
  case $lab_fw in
    bash-completion)
      . "$LAB_FW_PATH_BASH_COMPLETION" || lab_log "framework-error $lab_fw" ;;
    starship)
      export STARSHIP_CONFIG=$HOME/.lab/starship.toml STARSHIP_CACHE=$HOME/.cache/starship
      eval "$(starship init bash)" || lab_log "framework-error $lab_fw" ;;
    oh-my-posh)
      eval "$(oh-my-posh init bash --config "$HOME/.lab/posh.omp.json")" || lab_log "framework-error $lab_fw" ;;
    atuin)
      export ATUIN_CONFIG_DIR=$HOME/.lab/atuin
      eval "$(atuin init bash)" || lab_log "framework-error $lab_fw" ;;
    zoxide)
      eval "$(zoxide init bash)" || lab_log "framework-error $lab_fw" ;;
    mise)
      eval "$(mise activate bash)" || lab_log "framework-error $lab_fw" ;;
    fzf)
      eval "$(fzf --bash)" || lab_log "framework-error $lab_fw" ;;
  esac
done
unset lab_fw

# Prints FW=[ok:a,b missing:c] for the frameworks that are active right now.
lab_fw_status() {
  local fw ok= missing=
  for fw in "${lab_fw_requested[@]}"; do
    if case $fw in
      bash-preexec) declare -F __bp_preexec_invoke_exec >/dev/null ;;
      bash-completion) declare -F _comp_initialize >/dev/null || declare -F _init_completion >/dev/null ;;
      starship) [ "${STARSHIP_SHELL:-}" = bash ] ;;
      oh-my-posh) declare -F _omp_hook >/dev/null ;;
      atuin) [ -n "${ATUIN_SESSION:-}" ] ;;
      zoxide) declare -F z >/dev/null && zoxide add "$HOME/.lab" && z .lab >/dev/null && [ "$PWD" = "$HOME/.lab" ] && cd - >/dev/null ;;
      mise) declare -F mise >/dev/null ;;
      fzf) declare -F __fzf_history__ >/dev/null ;;
      *) false ;;
    esac; then ok=${ok:+$ok,}$fw; else missing=${missing:+$missing,}$fw; fi
  done
  printf 'FW=[ok:%s missing:%s]\n' "$ok" "$missing"
}
