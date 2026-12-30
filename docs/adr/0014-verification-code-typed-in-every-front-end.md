---
status: accepted
---
# The verification code is typed in every front end

The first design let a window show the verification code among two decoys, for the host person to pick the one their helper names, while terminal mode had them type it. Every front end now has it typed, and the host core no longer makes decoys: a request for approval carries the helper's label, the device key's fingerprint and whether commands will run elevated, and no code. A click on one of three is right one time in three for a person who was told nothing; a typed code is right one time in a million. And with no code on the screen there is nothing to read out to a caller who asks what it says. The host core does not hand the code to the front end. One way to the screen is left: the helper chooses its label as well as the code, and the label can spell the code out. Every front end therefore shows the label only through `reach_text::shown_label`, which hides its digits if there are more than three. That narrows the way and does not close it: a code written in words or look-alike letters still shows (the residual of threat 24 in the [threat model](../architecture/threat-model.md)). Where the code comes from and how it reaches the host is as in [ADR 0008](0008-random-verification-code.md).

## Considered options

- **Pick one of three in a window, type in terminal mode.** One click, and no typing errors. Rejected: the wrong person gets in one time in three by a guess, and the screen shows the right code to anyone who can talk the host person into reading it out.
- **Keep the decoys in the event and leave showing them to the front end.** Rejected: nothing would use them, and a later front end could show them again without anyone deciding it.

## Consequences

- A typing error costs the invite, as it always has in terminal mode: a wrong code ends the attempt, and the host person has to make a new invite.
- The host core draws no randomness for a request, so a request can no longer fail for want of it.
