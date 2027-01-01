"""Windows/Vulkan read-only probe for an installation with at least two campaigns."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from test_settings_restart import click_menu, gui, press, vk, wait_for, window_for


def main():
    exe = Path(__file__).resolve().parents[1] / 'target/debug/ksp_client.exe'
    root = Path(os.environ.get('KSP_SAVES_DIR') or os.environ['KSP_GAME_ROOT'] + '/saves')
    original = {p: p.read_bytes() for p in root.glob('*/persistent.sfs')
                if p.parent.name.lower() not in ('training', 'scenarios')}
    counts = sorted(len(re.findall(rb'(?m)^\t\tVESSEL\s*$', data)) for data in original.values())
    if len(counts) < 2:
        raise ValueError('Need at least two campaigns')
    env = dict(os.environ, KSP_START_SCENE='kspMainMenu.unity', KSP_TRACE_MENU_HITS='1')
    with tempfile.TemporaryDirectory() as folder:
        log = Path(folder) / 'menu.log'
        with log.open('wb') as stderr:
            process = subprocess.Popen([exe], env=env, stderr=stderr)
            try:
                def text():
                    return log.read_text(encoding='utf-8', errors='replace')

                wait_for(process, lambda: 'First frame: MainMenu;' in text(), 'MainMenu', 120)
                hwnd = window_for(process.pid)
                time.sleep(2)  # Let the initial camera motion settle before probing hit boxes.
                click_menu(process, hwnd, log, 'Start Game')
                wait_for(process, lambda: 'Menu activation: Start Game' in text(), 'Start Game')
                time.sleep(2)
                click_menu(process, hwnd, log, 'Continue Game')
                expected = f'Continue Game: {len(counts)} saves, 0 skipped'
                wait_for(process, lambda: expected in text(), expected, 30)
                wait_for(process, lambda: 'catalog frame presented' in text(), 'catalog presentation')
                _, _, w, h = gui.GetClientRect(hwnd)
                x = round(w / 2 + min(680, w * .94) / 8)
                y = round(h / 2 + min(304, h * .94) * .375)
                point = x | (y << 16)
                gui.PostMessage(hwnd, vk.WM_MOUSEMOVE, 0, point)
                gui.PostMessage(hwnd, vk.WM_LBUTTONDOWN, vk.MK_LBUTTON, point)
                gui.PostMessage(hwnd, vk.WM_LBUTTONUP, 0, point)
                wait_for(process, lambda: 'preview slot 1,' in text(), 'Inspect click')
                for i in range(len(counts)):
                    if i:
                        press(hwnd, process.pid, vk.VK_RETURN)
                    marker = f'preview slot {i+1},'
                    wait_for(process, lambda: marker in text(), marker)
                    press(hwnd, process.pid, vk.VK_RIGHT, vk.VK_ESCAPE, vk.VK_RIGHT)
                seen = re.findall(r'preview slot \d+, (\d+) vessels', text())
                if sorted(map(int, seen)) != counts:
                    raise RuntimeError(f'Unexpected vessel counts: {seen}')
                press(hwnd, process.pid, vk.VK_ESCAPE)
                click_menu(process, hwnd, log, 'Back')
                wait_for(process, lambda: 'Menu activation: Back' in text(), 'Back')
                time.sleep(2)
                click_menu(process, hwnd, log, 'Start Game')
                print('Verified slots and vessel counts:', counts)
            except Exception:
                print('\n'.join(line for line in text().splitlines() if 'Menu hit:' not in line)[-1400:].encode('ascii', 'replace').decode())
                raise
            finally:
                if process.poll() is None:
                    process.kill()
                process.wait()
                if any(p.read_bytes() != data for p, data in original.items()):
                    raise RuntimeError('Campaign contents changed')


if __name__ == '__main__':
    main()
