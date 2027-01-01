#!/usr/bin/python3
"""GTK4 Wayland chart, S4 24-bit sequence + 32-bit millisecond timestamp."""
import os
import sys
import time
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk, Gdk

app = Gtk.Application(application_id="local.spec009.counter")
epoch = time.monotonic_ns()
fps = int(os.environ.get("F2B_FPS", "60"))

def draw(area, cr, width, height):
    now = time.monotonic_ns()
    seq = (now - epoch) * fps // 1_000_000_000
    stamp = (time.time_ns() if "--epoch" in sys.argv else now) // 1_000_000 & 0xffffffff
    phase = seq // 2 % 7
    for y in range(0, height, 64):
        for x in range(0, width, 64):
            v = (32 + ((x // 64 * 17 + y // 64 * 31 + phase) % 7) * 30) / 255
            cr.set_source_rgb(v, v, v)
            cr.rectangle(x, y, 64, 64)
            cr.fill()
    cr.set_source_rgb(1, 1, 1)
    cr.rectangle(seq * 13 % max(1, width - 160),
                 32 + seq * 7 % max(1, height - 192), 160, 160)
    cr.fill()
    for bit in range(56):
        value = (seq >> bit) & 1 if bit < 24 else (stamp >> (bit - 24)) & 1
        v = (235 if value else 16) / 255
        cr.set_source_rgb(v, v, v)
        cr.rectangle(bit * 16, 0, 16, 16)
        cr.fill()

def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="spec009-counter")
    window.set_default_size(1920, 1080)
    area = Gtk.DrawingArea()
    area.set_draw_func(draw)
    window.set_child(area)
    def tick(widget, clock):
        widget.queue_draw()
        return True
    area.add_tick_callback(tick)
    monitors = Gdk.Display.get_default().get_monitors()
    for i in range(monitors.get_n_items()):
        monitor = monitors.get_item(i)
        if monitor.get_connector() == sys.argv[1]:
            window.fullscreen_on_monitor(monitor)
            break
    else:
        raise RuntimeError("requested monitor unavailable")
    window.present()

app.connect("activate", activate)
app.run([])
