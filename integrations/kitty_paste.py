"""Kitty Ctrl+V bridge for Codex on compositors without global clipboard access."""

import os
import tempfile
from pathlib import Path

from kittens.tui.handler import result_handler
from kitty.fast_data_types import add_timer


def main(args):
    pass


def is_codex(pid):
    try:
        return Path(os.readlink(f"/proc/{pid}/exe")).name == "codex"
    except OSError:
        return False


def attach(window, pid, directory, image, suffix):
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Codex may read the path only when the user submits their prompt.
    # Retain one private directory per process until it or its terminal exits.
    cache = getattr(window, "mywm_attachments", None)
    if cache is None:
        cache = window.mywm_attachments = {}
        window.actions_on_close.append(lambda _: cache.clear())
    if pid not in cache:
        cache[pid] = tempfile.TemporaryDirectory(dir=directory, prefix="codex-")

        def cleanup(_):
            if pid in cache and is_codex(pid):
                add_timer(cleanup, 30, False)
            else:
                cache.pop(pid, None)

        add_timer(cleanup, 30, False)
    with tempfile.NamedTemporaryFile(dir=cache[pid].name, suffix=suffix, delete=False) as f:
        f.write(image)
        path = f.name
    window.paste_text(path)


@result_handler(no_ui=True)
def handle_result(args, data, target_window_id, boss):
    window = boss.window_id_map.get(target_window_id)
    if not window:
        return
    pid = next((p["pid"] for p in window.child.foreground_processes if is_codex(p["pid"])), None)
    if pid is None:
        window.send_key("ctrl+v")
        return

    clipboard = boss.clipboard
    formats = clipboard.get_available_mime_types_for_paste()
    for mime, suffix in (("image/png", ".png"), ("image/jpeg", ".jpg"), ("image/webp", ".webp")):
        if mime in formats:
            image = clipboard.get_mime_data(mime)
            if image:
                attach(window, pid, Path(args[1]), image, suffix)
                return
    text = clipboard.get_text()
    if text:
        window.paste_with_actions(text)
