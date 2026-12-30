# SSH tabs and the session multiplexer

An SSH tab runs the Windows OpenSSH client, `GetSystemDirectoryW()\OpenSSH\ssh.exe`,
in a new ConPTY tab. A copy on `PATH`, beside `bayan.exe`, or named by an
environment variable is never used, including when Bayan is elevated. The
command palette row «فتح SSH» lists hosts from `ssh_hosts` in
`config.json` and from `Host` lines in `~/.ssh/config`. Wildcard patterns
(`*`, `?`) and `Match` blocks are not destinations. The host is the tab
title. A host that starts with `-` is rejected, and `--` is placed before
the destination so the host cannot become an ssh option. Bayan does not
store a password; authentication stays with the ssh agent and keys.

```json
{ "ssh_hosts": ["example.com", "me@bastion.example"] }
```

`Include` directives inside the ssh config are not followed. An IPv6
literal is not a palette token; give it a `Host` alias and Bayan will pass
that alias to `ssh.exe`.

The palette's «هوية SSH» row, and the same row in the SSH and right-click
menus, lists the key pairs in `~/.ssh` — a private key with a `.pub`
sibling — plus a Default row that clears the choice. The selected key is
passed as `ssh -i <path>` before `-p` and `--`; it stays in effect for the
session until changed and is not written to `config.json` or
`session.json`. Bayan reads no key material: only the path reaches
`ssh.exe`. Keys without a `.pub` sibling are not listed, and a spaced path
is quoted in the displayed command line and passed as one argv element.
When no key pairs are found the picker still opens with the Default row and
a «لا أزواج مفاتيح في ~/.ssh» hint; a chosen key that goes missing is
refused with a card before `ssh.exe` starts.

The multiplexer is off unless config says so:

```json
{ "mux": { "enabled": true } }
```

With it on, «فتح SSH» asks a per-user server (`bayan --mux-server`) to own
the ConPTY. The window talks to that process over a named pipe. The pipe's
DACL allows only the current user's SID, the first instance is created with
`FILE_FLAG_FIRST_PIPE_INSTANCE`, and the mode includes
`PIPE_REJECT_REMOTE_CLIENTS`. The client opens the pipe with identification
QoS and accepts it only when the owner and the server process are that same
SID, so another account cannot sit on the name and read keystrokes. Both
ends are opened with `FILE_FLAG_OVERLAPPED`. The first version used
synchronous handles, with one thread reading each end while another wrote
it; Windows serializes I/O on a synchronous handle, so a write waits for
the read already pending and the first `Spawn` would never have left the
window. It passed CI because no test sent a frame through a real pipe;
one does now, in both directions, with both reads parked first. The
server writes each window's frames on that window's own thread from a
queue of 1024, so a window that stops reading cannot stall the others;
when its queue fills it is disconnected and its sessions stay in the
server, detached. An
elevated window does not start the server and does not connect: the pipe
name is only the user SID, and a normal process of that user must not be
able to ask an admin server to spawn a program. Several windows can connect
at once; each gets its own pipe instance. «فصل الجلسة» drops the tab and
leaves the session running in the server. «إعادة الاتصال» lists those
sessions and opens one again. The live replay is capped at 256 KiB, starts
on a UTF-8 and escape-sequence boundary, and device queries (`CSI 6n`,
`CSI c`, OSC `?`) are removed so they are not answered into the live
session. A session whose shell has exited restores from a bounded 4 MiB
disk ring (`~/.bayan/mux/<id>.log`), replayed through the same boundary and
query strip. «إنهاء الجلسة» kills one. Closing the window kills sessions
that are still attached and leaves the server running while any detached
session remains. The server process exits when the last session ends, and a
child exit keeps the process's status code.

A shell Bayan started itself (PowerShell, cmd, WSL) stays in the window
process, so the existing prompt injection is unchanged. Moving that ConPTY
into the server with `DuplicateHandle` is not done. The disk ring above
restores a mux session's recent output; full grid persistence for in-window
shells is still a separate item.
