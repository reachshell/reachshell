---
status: accepted
---
# A fingerprint is written in letters

A key fingerprint was written as OpenSSH writes it, `SHA256:` and base64, which has digits. On the approval screen it stands above six boxes for a six-digit code, and whoever holds an invite can try device keys until the fingerprint shows six digits in a row, choose those as the code, and hope that the host person types what they see. So a fingerprint is now written in letters only: two for each byte, in sixteen groups of four with a hyphen between them, such as `xfsb-tggd-pnzt-ctcg-przs-zgtn-ppjz-spdg-dkrx-gcxg-jgps-pfgt-rgph-ppcs-knhd-snhh`. It is the same SHA-256 of the same bytes. The sixteen letters are `bcdfghjknprstvxz`, for 0 to 15 in this order: no vowel and no `y`, so that they hardly spell a word, and none of `l`, `m`, `q` and `w`, which are easily taken for `1`, `rn`, `g` and `vv`. Four of the sixteen, `z`, `s`, `b` and `g`, can be read as 2, 5, 6 and 9 in some fonts and handwritings. That is accepted: the code boxes take no letter, and only the four left out above, the vowels and `y` could stand in for them. It is written in lower case and read in either. It has no label in front, which would say nothing that the place it stands in does not, and no sign that a shell or a double-click treats specially but the hyphen. This is the one form everywhere, on every screen and in the audit log, because the fingerprint is there to be compared with the log; `reach_proto::ids` alone writes and reads it. It is 79 characters long, so the approval shows it in two lines of eight groups, the second marked as going on.

## Considered options

- **Keep base64 and change the screen only.** Rejected: what the host person sees could not be compared with the audit log.
- **Keep base64 and hide or break up its digits on the screen.** Rejected: the same, and a fingerprint with holes identifies less.
- **Hexadecimal.** As simple and as long, and everyone knows it. Rejected: it has more digits than base64.
- **More letters, to be shorter**: 20 or 24 of them need 60 or 56. Rejected: no whole number of letters then stands for a byte, so it takes arithmetic on a large number, or blocks, and rules for the values that stand for nothing. It still does not fit one line of the approval beside its groups, and has to take back letters that look alike, or vowels.
- **Words from a list, or Bubble Babble**, the other form that OpenSSH has. Rejected: words are what a helper could look for among keys to tell the host person something, a list has to be shipped and kept the same for ever, and Bubble Babble is made to be pronounced and has vowels.

## Consequences

- `ssh-keygen -l` shows another form of the same value. Nobody has to compare the two: the device key is used by reachshell alone.
- Audit logs from before have the former form. `audit compare` reads both and compares the keys. An older `audit compare` takes the new form for another key.
- A person cannot compare a log from before with the screen by eye, as when they want to know whether a helper of last month has the same device key. No command helps: `audit compare` takes only the two logs of one session and prints no key. What they can do is convert the 43 characters behind `SHA256:` in the old log, in a shell on macOS or Linux: `printf %s= '<the 43 characters>' | base64 -d | xxd -p -c 32 | tr 0-9a-f bcdfghjknprstvxz | sed 's/..../&-/g; s/-$//'`.
- What is left to whoever tries keys is in threat 24 of the [threat model](../architecture/threat-model.md).
