#!/bin/sh
# Fake app-server exercising the supported image dynamic-tool wire contract.
read_request() { IFS= read -r request || exit 1; printf '%s\n' "$request" >> "$RECA_BS_TEST_PROTOCOL"; }
read_request
printf '%s\n' '{"id":1,"result":{}}'
read_request
read_request
if [ -n "$RECA_BS_TEST_TEXT_MODEL" ]; then
    printf '%s\n' '{"id":2,"result":{"data":[{"model":"fixture-text","isDefault":true,"inputModalities":["text"]}],"nextCursor":null}}'
else
    printf '%s\n' '{"id":2,"result":{"data":[{"model":"fixture-vision","isDefault":true,"inputModalities":["text","image"]}],"nextCursor":null}}'
fi
read_request
if [ -n "$RECA_BS_TEST_TEXT_MODEL" ]; then
    case "$request" in *dynamicTools*) exit 2;; esac
else
    case "$request" in *dynamicTools*) ;; *) exit 2;; esac
fi
printf '%s\n' '{"id":3,"result":{"thread":{"id":"desktop-thread"},"model":"fixture-vision","activePermissionProfile":{"id":":danger-full-access"}}}'
read_request
printf '%s\n' '{"id":4,"result":{"turn":{"id":"desktop-turn","status":"inProgress"}}}'
if [ -z "$RECA_BS_TEST_TEXT_MODEL" ]; then
    printf '%s\n' '{"id":"desktop-call","method":"item/tool/call","params":{"threadId":"desktop-thread","turnId":"desktop-turn","tool":"inspect_window","arguments":{"window":"active"},"callId":"image-call","namespace":null}}'
    read_request
fi
printf '%s\n' '{"method":"item/completed","params":{"threadId":"desktop-thread","item":{"id":"final","type":"agentMessage","text":"Offline image protocol verified","phase":"final_answer"}}}'
printf '%s\n' '{"method":"turn/completed","params":{"threadId":"desktop-thread","turn":{"id":"desktop-turn","status":"completed"}}}'
