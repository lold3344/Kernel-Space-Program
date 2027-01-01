"""Opt-in Windows Vulkan test. Requires pywin32, PyYAML, KSP_DIR and KSP_SETTINGS_DATA.

Run after cargo build -p ksp_client. Only the test windows receive keyboard messages.
"""
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import win32api
import win32con as vk
import win32gui as gui
import win32process
import yaml


def wait_for(process, predicate, label, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f'Client exited during {label}: {process.returncode}')
        if predicate():
            return
        time.sleep(0.1)
    raise TimeoutError(label)


def window_for(pid):
    windows = []
    def collect(hwnd, _):
        if (win32process.GetWindowThreadProcessId(hwnd)[1] == pid
                and gui.GetWindowText(hwnd) == 'Kernel Space Program'):
            windows.append(hwnd)
    gui.EnumWindows(collect, None)
    if len(windows) != 1:
        raise RuntimeError(f'Expected one client window, got {windows}')
    return windows[0]


def fullscreen(hwnd):
    monitor = win32api.GetMonitorInfo(win32api.MonitorFromWindow(hwnd))['Monitor']
    caption = gui.GetWindowLong(hwnd, vk.GWL_STYLE) & vk.WS_CAPTION
    return not caption and gui.GetWindowRect(hwnd) == monitor


def press(hwnd, pid, *keys):
    for key in keys:
        if window_for(pid) != hwnd:
            raise RuntimeError('Client window changed')
        bits = 1 | (win32api.MapVirtualKey(key, 0) << 16)
        gui.PostMessage(hwnd, vk.WM_KEYDOWN, key, bits)
        gui.PostMessage(hwnd, vk.WM_KEYUP, key, bits | 0xc0000000)


def click_menu(process, hwnd, log, name):
    # Search the animated menu using pointer hit feedback, without moving the desktop cursor.
    _, _, width, height = gui.GetClientRect(hwnd)
    step = max(6, height // 50)
    with log.open(encoding='utf-8', errors='replace') as stream:
        stream.seek(0, 2)
        for _ in range(4):
            for y in range(step, height, step):
                if window_for(process.pid) != hwnd:
                    raise RuntimeError('Client window changed')
                for x in range(step, width, step * 2):
                    gui.SendMessageTimeout(hwnd, vk.WM_MOUSEMOVE, 0, x | (y << 16), 2, 2000)
                hits = re.findall(rf'Menu hit: {re.escape(name)} at (\d+),(\d+)', stream.read())
                if hits:
                    x, y = map(int, hits[len(hits) // 2])
                    point = x | (y << 16)
                    gui.PostMessage(hwnd, vk.WM_MOUSEMOVE, 0, point)
                    gui.PostMessage(hwnd, vk.WM_LBUTTONDOWN, vk.MK_LBUTTON, point)
                    gui.PostMessage(hwnd, vk.WM_LBUTTONUP, 0, point)
                    return
    raise RuntimeError(f'{name} was not reachable in the menu')


def run(exe, path, action, expected):
    log = path.with_name(action + '.log')
    env = dict(os.environ, KSP_SETTINGS_DATA=str(path), KSP_START_SCENE='kspsettings.unity')
    if action == 'menu':
        env.update(KSP_START_SCENE='kspMainMenu.unity', KSP_TRACE_MENU_HITS='1')
    with log.open('wb') as stderr:
        process = subprocess.Popen([exe], env=env, stderr=stderr)
        try:
            def logged(message, count=1, timeout=10):
                wait_for(process, lambda: log.read_text(errors='replace').count(message) >= count,
                         message, timeout)

            def send(*keys):
                press(hwnd, process.pid, *keys)

            if action == 'menu':
                logged('First frame: MainMenu;', timeout=120)
                hwnd = window_for(process.pid)
                click_menu(process, hwnd, log, 'Settings')
                logged('First frame: Settings;', timeout=120)
                send(vk.VK_ESCAPE)
                logged('First frame: MainMenu;', count=2, timeout=120)
                print('MainMenu -> Settings -> MainMenu passed')
                return
            logged('First frame: Settings;', timeout=120)
            hwnd = window_for(process.pid)
            if fullscreen(hwnd) != expected:
                raise RuntimeError(f'{action}: wrong startup mode {gui.GetWindowRect(hwnd)}')
            print(action, 'startup fullscreen:', expected, gui.GetWindowRect(hwnd), flush=True)
            if action == 'verify':
                return
            # Serialized focus order: OK, Apply, Revert, Cancel, Reset.
            tab, enter = vk.VK_TAB, vk.VK_RETURN
            original = path.read_bytes()
            if action == 'reset':
                send(tab, tab, tab, tab, enter)
                logged('reset dialog visible=true; buttons=2')
                send(enter)  # Default action must be Cancel, even during a redraw.
                logged('reset dialog visible=false; buttons=5')
                if original != path.read_bytes() or not fullscreen(hwnd):
                    raise RuntimeError('Dismiss changed the saved display mode')
                send(enter)
                logged('reset dialog visible=true; buttons=2', 2)
                send(tab, enter)
            elif action == 'cancel':
                send(vk.VK_F11, tab, tab, tab, enter)
                logged('First frame: MainMenu;', timeout=120)
                if original != path.read_bytes() or fullscreen(hwnd) != expected:
                    raise RuntimeError('Cancel applied a pending change')
                return
            elif action == 'revert':
                send(vk.VK_F11, tab, tab, enter, tab, tab, tab, enter)
                logged('First frame: MainMenu;', timeout=120)
                if original != path.read_bytes() or fullscreen(hwnd) != expected:
                    raise RuntimeError('Revert followed by OK applied a pending change')
                return
            elif action == 'apply':
                send(vk.VK_F11, tab, enter)
            else:
                send(vk.VK_F11, enter)

            def changed():
                data = yaml.safe_load(path.read_text(encoding='utf-8'))
                return data.get('clientFullscreen') is (not expected) and fullscreen(hwnd) != expected

            wait_for(process, changed, action)
            if action != 'apply':
                logged('First frame: MainMenu;', timeout=120)
            print(action, 'saved and applied:', not expected, flush=True)
        except Exception:
            print(log.read_text(errors='replace')[-900:])
            raise
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()


def main():
    exe = Path(__file__).resolve().parents[1] / 'target/debug/ksp_client.exe'
    source = Path(os.environ['KSP_SETTINGS_DATA']).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='settings-restart-') as folder:
        path = Path(folder) / source.name
        for file in [source, source.with_name('recovery.json'), *source.parent.glob('*.png')]:
            shutil.copyfile(file, path.parent / file.name)
        initial = yaml.safe_load(path.read_text(encoding='utf-8'))
        mode = initial.get('clientFullscreen', False)
        actions = [('apply', mode), ('ok', not mode), ('revert', mode), ('cancel', mode)]
        if not mode:
            actions.append(('apply', False))
        for action, expected in actions + [('reset', True), ('verify', False), ('menu', False)]:
            run(exe, path, action, expected)
            if yaml.safe_load(path.read_text(encoding='utf-8'))['components'] != initial['components']:
                raise RuntimeError('Recovery components changed')


if __name__ == '__main__':
    main()
