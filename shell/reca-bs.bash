# source <(reca-bs --shell-integration bash)
export RECA_BS_TERMINAL_ID="bash-$$-$RANDOM-$(date +%s)"
export RECA_BS_DIRECTORY_EPOCH=0
__reca_bs_last_pwd=$PWD
__reca_bs_pwd() {
    if [[ "$PWD" != "$__reca_bs_last_pwd" ]]; then
        export RECA_BS_DIRECTORY_EPOCH=$((RECA_BS_DIRECTORY_EPOCH + 1))
        __reca_bs_last_pwd=$PWD
        command reca-bs --shell-notify -C "$PWD" >/dev/null
    fi
}
cd() { builtin cd "$@" && __reca_bs_pwd; }
pushd() { builtin pushd "$@" && __reca_bs_pwd; }
popd() { builtin popd "$@" && __reca_bs_pwd; }
__reca_bs_prompt() { __reca_bs_pwd; export RECA_BS_PROMPT="${PS1@P}"; export RECA_BS_PROMPT_DIR="$PWD"; }
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND+=(__reca_bs_prompt)
else
    PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND; }__reca_bs_prompt"
fi
command reca-bs --shell-notify -C "$PWD" >/dev/null
reca-bs-cd() { local directory; directory=$(command reca-bs --session-directory "$1") && cd -- "$directory"; }
