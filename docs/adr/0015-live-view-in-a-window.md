---
status: accepted
---
# What a live view is in a window

Invariant 5 asks for a live view and a disconnect control, and a window can be minimised, covered, on another desktop or behind a locked screen. The program guarantees three things. It never hides itself: it is built visible, shows itself in its first frame whatever a shortcut said, and has no tray icon to go to. It raises itself for an approval request, since nothing can go on without the person. And it ends a session it cannot draw: a window that the system asks to draw and that does not for 10 seconds is no live view. Everything else is left to the person. They may minimise or cover the window and lock the screen, and the session goes on, as it does under a covered terminal; what happened meanwhile is in the view when they look again, within its bounds: 256 KiB of output are shown for each command, and 96 MiB are kept in all, of which the oldest commands and transfers that have ended go first. What is left out is counted or announced there, and the audit log has it within bounds of its own. The cost is that at such times neither the live view nor "Disconnect" is before their eyes.

## Considered options

- **End the session, or hold every command, whenever the window is not in sight.** The stricter reading. Rejected: a locked screen would end every long session, and a terminal promises no more: that somebody looks at it is nothing the program can check there either.
- **Raise the window for every command.** Rejected: it takes the keyboard from whatever the person is doing, many times an hour, and teaches them to click it away.
- **Judge by "is minimised".** Rejected: under Wayland no field says so, and a covered window is not minimised. The watch asks whether the system wanted a frame and none came.

## Consequences

- A window that is reported away and then hangs is not noticed until it is asked to draw again.
- The watch needs a signal from the system. It is on everywhere and does not find out whether there is one: where there is none, a session can end because its window is away. All systems looked at give it, GNOME on Wayland among them (threat 28), so the way around that was planned for Wayland, to run through X11 or without the watch, was not needed.
- A window that draws and whose picture does not reach the screen is not noticed.
- A window in sight that stands still is never excused, whatever keeps it from drawing. On Windows an open window menu and a held button of the title bar did, and ended the session after 10 seconds (VM, 2027-01-01). The answer is that the window is drawn while the menu is open and takes the press on such a button itself, and not that this time counts as away.
