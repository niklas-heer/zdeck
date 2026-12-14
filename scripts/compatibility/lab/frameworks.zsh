# zdeck compatibility lab: loads the Zsh frameworks named in LAB_FRAMEWORK
# (comma separated). The harness passes each script-based framework's entry
# file as LAB_FW_PATH_<NAME>, after checking that it exists. Nothing here
# reaches the network: update checks are off and the harness also runs every
# session in an empty network namespace.
typeset -ga lab_fw_requested
lab_fw_requested=(${(s:,:)LAB_FRAMEWORK})

lab_fw_load() {
  local phase=$1 fw
  for fw in $lab_fw_requested; do
    case $phase:$fw in
      early:oh-my-zsh)
        export ZSH=$LAB_FW_PATH_OH_MY_ZSH ZSH_CACHE_DIR=$HOME/.cache/oh-my-zsh
        ZSH_COMPDUMP=$HOME/.lab/zcompdump-omz DISABLE_AUTO_UPDATE=true
        ZSH_DISABLE_COMPFIX=true ZSH_THEME=robbyrussell plugins=(git)
        mkdir -p "$ZSH_CACHE_DIR"
        source "$ZSH/oh-my-zsh.sh" || lab_log "framework-error $fw" ;;
      early:zsh-autocomplete)
        source "$LAB_FW_PATH_ZSH_AUTOCOMPLETE" || lab_log "framework-error $fw" ;;
      late:starship)
        export STARSHIP_CONFIG=$HOME/.lab/starship.toml STARSHIP_CACHE=$HOME/.cache/starship
        eval "$(starship init zsh)" || lab_log "framework-error $fw" ;;
      late:oh-my-posh)
        eval "$(oh-my-posh init zsh --config "$HOME/.lab/posh.omp.json")" || lab_log "framework-error $fw" ;;
      late:powerlevel10k)
        POWERLEVEL9K_DISABLE_CONFIGURATION_WIZARD=true
        POWERLEVEL9K_INSTANT_PROMPT=off
        source "$LAB_FW_PATH_POWERLEVEL10K" || lab_log "framework-error $fw" ;;
      late:atuin)
        export ATUIN_CONFIG_DIR=$HOME/.lab/atuin
        eval "$(atuin init zsh)" || lab_log "framework-error $fw" ;;
      late:zoxide)
        eval "$(zoxide init zsh)" || lab_log "framework-error $fw" ;;
      late:mise)
        eval "$(mise activate zsh)" || lab_log "framework-error $fw" ;;
      late:fzf)
        source <(fzf --zsh) || lab_log "framework-error $fw" ;;
      late:zsh-autosuggestions)
        source "$LAB_FW_PATH_ZSH_AUTOSUGGESTIONS" || lab_log "framework-error $fw" ;;
      late:zsh-syntax-highlighting)
        # Upstream asks to be sourced last, after every other widget exists.
        ;;
    esac
  done
  if [[ $phase == late && ${lab_fw_requested[(Ie)zsh-syntax-highlighting]} -gt 0 ]]; then
    source "$LAB_FW_PATH_ZSH_SYNTAX_HIGHLIGHTING" || lab_log "framework-error zsh-syntax-highlighting"
  fi
}

# Prints FW=[ok:a,b missing:c] for the frameworks that are active right now.
lab_fw_status() {
  local fw ok=() missing=()
  for fw in $lab_fw_requested; do
    case $fw in
      starship) [[ $STARSHIP_SHELL == zsh ]] ;;
      oh-my-posh) (( $+functions[_omp_get_prompt] )) ;;
      powerlevel10k) (( $+functions[p10k] )) ;;
      atuin) [[ -n $ATUIN_SESSION ]] && (( $+functions[_atuin_precmd] )) ;;
      zoxide) (( $+functions[z] )) && zoxide add "$HOME/.lab" && z .lab >/dev/null && [[ $PWD == $HOME/.lab ]] && cd - >/dev/null ;;
      mise) (( $+functions[mise] )) ;;
      fzf) [[ -n ${widgets[fzf-history-widget]} ]] ;;
      oh-my-zsh) (( $+functions[omz] )) ;;
      zsh-autocomplete) [[ -n ${(M)${(k)functions}:#.autocomplete*} ]] ;;
      zsh-autosuggestions) (( $+functions[_zsh_autosuggest_start] )) ;;
      zsh-syntax-highlighting) (( $+functions[_zsh_highlight] )) ;;
      *) false ;;
    esac && ok+=($fw) || missing+=($fw)
  done
  print -r -- "FW=[ok:${(j:,:)ok} missing:${(j:,:)missing}]"
}
