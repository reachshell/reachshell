---
status: accepted
---
# The address of the project's relay is in the source, its token is not

Until now no relay was built in: whoever helps had to run one or know one, and make a setup text in a terminal. The maintainer decided on 2027-01-01 that the helper starts the app and enters everything there. So the app's source names one relay address, that of the project, `wss://relay.reachshell.dev`, and the screen on which a helper sets up their relay starts with it. It is a suggestion in a field that can be changed, and nothing connects to it before the person has pressed "Continue" on that screen, which asks the relay once whether it lets them in. The access token is never in the source, in a build or in a download: the helper enters it once, and it is stored with the address as the same setup text, in the same owner-only file `relay_setup`, that a host person's app already keeps. There is one such file for both roles. This replaces the decision "there is no built-in default relay" in the design of version 1 and the non-goal "a default relay compiled into a build" of milestone 3.

## Considered options

- **No address, as before.** Rejected: a helper without a relay of their own has nothing to enter, and with one types an address nobody has checked for them.
- **Address and token in the source.** Rejected: the source and every download are public, so the token would be too, and changing it would need a new build for everyone.
- **A file beside the program in the download.** It exists (`reachshell-setup.txt`) and stays, for a helper who prepares a copy for one person. As the only way it would put a token into a public archive, or need an archive for each helper.
- **Using the address without asking, for both roles.** Rejected: a host would then dial a relay that nobody named to the host person, and a relay that asks for a token refuses anyway.
- **A store for each role.** Rejected: a person who helps today and is helped tomorrow would set up the same relay twice, and "Forget" would leave a token behind.

## Consequences

- The command-line program has no default: `setup-text` and `host` still have to be told a relay. A host person still pastes a setup text ([ADR 0013](0013-relay-set-up-by-one-pasted-text.md)); the two fields are only for the helper, who is the one that knows address and token.
- Whoever controls the name of that relay gets the connections of everybody who kept the suggestion. They learn what any relay learns (addresses, times, amounts) and receive the token, and read no session: end-to-end encryption and the pinned host key do not depend on the relay.
- If the address changes, a stored setup keeps the old one until the person replaces it. Nothing changes it without a word.
- The token is now stored on helpers' computers as well, and is in every setup text and invite they pass on. The maintainer hands out the tokens for the project's relay. Whether it ever works without one belongs to milestone 4.
