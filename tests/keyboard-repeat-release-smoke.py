"""Actual ordinary release input path and Qt key events in a private compositor."""
import os
import re
import sys
import time
from pathlib import Path

from private_headless import PrivateHeadlessSession, wait_for

root, weston, wm, client = map(Path, sys.argv[1:5])
mode = sys.argv[5]
assert mode in ("on", "off")
isolated = mode == "on"


def events(s, tag):
    text = (s.root / (tag + ".log")).read_text(errors="replace")
    return {
        "down": len(re.findall(r"^A_DOWN 0$", text, re.M)),
        "repeat": len(re.findall(r"^A_DOWN 1$", text, re.M)),
        "up": len(re.findall(r"^A_UP 0$", text, re.M)),
        "leave": len(re.findall(r"wl_keyboard[#@]\d+\.leave\(", text)),
    }


def switch(s, bank):
    s.key(125, True)
    try:
        s.key(31, True)
        s.key(31, False)
    finally:
        s.key(125, False)
    wait_for(lambda: s.ipc("status")["bank"] == bank, bank + " workspace")


def app(s, tag):
    old = set(s.windows())
    s.launch_client([client], tag, {"WAYLAND_DEBUG": "client"})

    def mapped():
        added = set(s.windows()) - old
        if len(added) == 1:
            return next(iter(added))

    ident = wait_for(mapped, tag + " mapped", 20)
    s.ipc("focus", id=ident)
    wait_for(lambda: s.windows().get(ident, {}).get("focused"), tag + " focused")
    return ident


def wait_repeat(s, tag, prior):
    wait_for(lambda: events(s, tag)["repeat"] > prior["repeat"], tag + " native Qt repeat", 5)


def no_further_repeats(s, tag):
    repeats = events(s, tag)["repeat"]
    time.sleep(2)
    assert events(s, tag)["repeat"] == repeats, (tag, "post-release repeats", events(s, tag))


with PrivateHeadlessSession(
    root, weston, wm,
    parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],
    parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],
    executables=[client], size=(1280, 720), focus_config=isolated,
) as s:
    assert s.ipc("status")["retain_workspace_focus"] == isolated
    assert not s.stat_socket.exists()
    normal = app(s, "normal")
    initial = events(s, "normal")
    s.key(30, True)
    try:
        wait_repeat(s, "normal", initial)
    finally:
        s.key(30, False)
    wait_for(lambda: events(s, "normal")["up"] > initial["up"], "real Qt A release", 5)
    no_further_repeats(s, "normal")

    s.ipc("workspace", bank="normal", slot=2)
    peer = app(s, "peer")
    s.ipc("workspace", bank="normal", slot=1)
    wait_for(lambda: s.windows().get(normal, {}).get("focused"), "first slot restored")
    before = events(s, "normal")
    other = events(s, "peer")
    s.key(30, True)
    try:
        wait_repeat(s, "normal", before)
        s.ipc("workspace", bank="normal", slot=2)
        wait_for(lambda: s.windows().get(peer, {}).get("focused"), "second slot restored")
    finally:
        s.key(30, False)
    if isolated:
        wait_for(lambda: events(s, "normal")["up"] == before["up"] + 1, "hidden slot release")
        assert events(s, "normal")["leave"] == before["leave"]
    else:
        wait_for(lambda: events(s, "normal")["leave"] > before["leave"], "ordinary slot leave")
    no_further_repeats(s, "normal")
    assert all(events(s, "peer")[k] == other[k] for k in ("down", "repeat"))
    s.ipc("workspace", bank="normal", slot=1)
    wait_for(lambda: s.windows().get(normal, {}).get("focused"), "normal slot reacquired")
    print("REAL_RELEASE_QT_SLOT_REPEAT_PASS", mode, flush=True)

    switch(s, "special")
    special = app(s, "special")
    switch(s, "normal")
    s.ipc("focus", id=normal)
    before = events(s, "normal")
    hidden_target_before = events(s, "special")
    s.key(30, True)
    try:
        wait_repeat(s, "normal", before)
        switch(s, "special")
        wait_for(lambda: s.windows().get(special, {}).get("focused"), "special app focused")
    finally:
        s.key(30, False)
    if isolated:
        wait_for(lambda: events(s, "normal")["up"] > before["up"], "hidden owner's real Qt release", 5)
        assert events(s, "normal")["leave"] == before["leave"], "isolated owner lost keyboard focus"
    else:
        wait_for(lambda: events(s, "normal")["leave"] > before["leave"], "ordinary keyboard leave", 5)
    # This is an event-path test, not a timer-profile estimate. Qt itself must
    # stop generating repeat events after the acknowledged release.
    time.sleep(.15)
    no_further_repeats(s, "normal")
    after = events(s, "special")
    assert (after["down"], after["repeat"]) == (
        hidden_target_before["down"], hidden_target_before["repeat"]
    ), ("foreign bank received original held key", after)

    switch(s, "normal")
    again = events(s, "normal")
    s.key(30, True)
    try:
        wait_repeat(s, "normal", again)
    finally:
        s.key(30, False)
    wait_for(lambda: events(s, "normal")["up"] > again["up"], "reacquired Qt A release", 5)
    no_further_repeats(s, "normal")
    assert not s.stat_socket.exists()
    print("REAL_RELEASE_QT_KEY_REPEAT_PASS", mode, "same-bank, cross-bank, reacquired; zero post-release repeats", flush=True)
