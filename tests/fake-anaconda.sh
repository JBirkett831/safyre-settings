#!/bin/bash
# Stand-in for `anaconda --cmdline --kickstart <ks>`, used by the
# install helper's tests and for screenshots. Prints a first line saying
# what it was given, then the lines of $FAKE_LOG (a real Anaconda run,
# tests/fixtures/anaconda-*.log), then exits $FAKE_EXIT (default 0).
# FAKE_STOP: when a line equals this, wait FAKE_STOP_SECS (default 600)
# before going on. FAKE_HANG: after the last line, wait this many seconds
# (Anaconda sleeps 180 s after a failure). FAKE_TMP: write anaconda.log,
# storage.log and packaging.log there (as Anaconda does in /tmp).
ks="${*: -1}"
printf 'fake: product=%s systemctl=%s args=%s ks=%s\n' \
    "$ANACONDA_PRODUCTNAME" "$(command -v systemctl)" "$*" "$(test -f "$ks" && echo there)"
if [ -n "$FAKE_TMP" ]; then
    for f in anaconda storage packaging; do echo "fake $f log" > "$FAKE_TMP/$f.log"; done
fi
while IFS= read -r line; do
    printf '%s\n' "$line"
    if [ -n "$FAKE_STOP" ] && [ "$line" = "$FAKE_STOP" ]; then
        sleep "${FAKE_STOP_SECS:-600}"
    fi
done < "${FAKE_LOG:-/dev/null}"
[ -n "$FAKE_HANG" ] && sleep "$FAKE_HANG"
exit "${FAKE_EXIT:-0}"
