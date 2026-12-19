# source (reca-bs --shell-integration fish | psub)
set -gx RECA_BS_TERMINAL_ID "fish-$fish_pid-"(random)"-"(date +%s)
set -gx RECA_BS_DIRECTORY_EPOCH 0
function __reca_bs_pwd --on-variable PWD
    set -gx RECA_BS_DIRECTORY_EPOCH (math $RECA_BS_DIRECTORY_EPOCH + 1)
    command reca-bs --shell-notify -C "$PWD" >/dev/null
end
function __reca_bs_prompt --on-event fish_prompt
    set -gx RECA_BS_PROMPT (fish_prompt | string collect)
    set -gx RECA_BS_PROMPT_DIR "$PWD"
end
command reca-bs --shell-notify -C "$PWD" >/dev/null
function reca-bs-cd
    set -l directory (command reca-bs --session-directory "$argv[1]")
    and cd -- "$directory"
end
