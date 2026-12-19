#!/bin/sh
# Offline fixture for RECA's shared app-server transport. The sandbox probe is
# tested separately against the real installed CLI, never simulated as proof.
for a in "$@"; do if [ "$a" = sandbox ]; then exit 0; fi; done
if [ -n "$RECA_BS_TEST_ARGS" ]; then printf '%s\n' "$@" > "$RECA_BS_TEST_ARGS"; fi
read_request() {
    IFS= read -r request || exit 1
    if [ -n "$RECA_BS_TEST_PROTOCOL" ]; then printf '%s\n' "$request" >> "$RECA_BS_TEST_PROTOCOL"; fi
}
read_request
if [ -n "$RECA_BS_TEST_INIT_ERROR" ]; then printf '{"id":1,"error":%s}\n' "$RECA_BS_TEST_INIT_ERROR"; exit 0; fi
printf '%s\n' '{"id":1,"result":{}}'
read_request
read_request
if [ -n "$RECA_BS_TEST_HELPER_TEMP" ]; then printf '%s' "$TMPDIR" > "$RECA_BS_TEST_HELPER_TEMP"; fi
if [ -n "$RECA_BS_TEST_THREAD_ERROR" ]; then printf '{"id":2,"error":%s}\n' "$RECA_BS_TEST_THREAD_ERROR"; exit 0; fi
case "$request" in *':danger-full-access'*) profile=':danger-full-access';; *) profile='reca_bs';; esac
if [ -n "$RECA_BS_TEST_PROFILE" ]; then profile="$RECA_BS_TEST_PROFILE"; fi
printf '{"id":2,"result":{"thread":{"id":"session-123"},"activePermissionProfile":{"id":"%s"}}}\n' "$profile"
read_request
printf '%s\n' '{"id":3,"result":{"turn":{"id":"turn-123","status":"inProgress"}}}'
