#!/bin/sh
# Explicitly fake desktop for protocol tests; never contacts the compositor.
if [ -n "$RECA_BS_TEST_DESKTOP_LOG" ]; then printf '%s\n' "$*" >> "$RECA_BS_TEST_DESKTOP_LOG"; fi
case "$1 $2" in
  '-j clients') printf '%s\n' '[{"address":"0x123","pid":100,"class":"offline-fixture","title":"Offline fixture","at":[20,30],"size":[8,4],"workspace":{"id":1,"name":"1"},"monitor":0,"mapped":true,"hidden":false}]';;
  '-j monitors') printf '%s\n' '[{"id":0,"name":"offline","x":0,"y":0,"width":800,"height":600,"scale":1,"activeWorkspace":{"id":1}}]';;
  '-j activewindow') printf '%s\n' '{"address":"0x123"}';;
  'dispatch '* ) printf '%s\n' ok;;
  *) exit 1;;
esac
