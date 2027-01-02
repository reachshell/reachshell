---
status: accepted
---
# The app learns its relay from one pasted setup text

A host person who has never opened a terminal has to tell the app which relay to use, and the relay may ask for an access token. Both travel in one setup text, which the helper makes with `reachshell setup-text` and sends, and the host person pastes once. It is built like the invite, with a prefix of its own (`rss1.`, the invite's `rs1.` with one letter more, the digit being the version) and then base64url of a version byte, the token, the relay address and a checksum, so that it survives chat programs by the same cleaning, a cut text is noticed, and each of the two readers can tell the other's text and say so. It carries those two things and nothing else, and it gives nobody access to a host. The checksum is no authentication and base64 hides nothing: a text can name any relay, which is untrusted by design, and who has it has the token (threat 27). Its readers are the app and nothing in terminal mode, which keeps `--relay` and `--relay-token`.

The app asks for the text when "Get help" is pressed without a relay, and not at its start, which is for both sides ([overview](../architecture/overview.md#the-app)).

## Considered options

- **Two fields, address and token.** Nothing new to parse. Rejected: two things to send and to mix up, and the token is on the screen as a word of its own. That is for the host person, who knows neither; a helper, who knows both, has the two fields, and the app makes the setup text from them.
- **A settings file only.** Fine for a prepared installation, and kept for that in addition: it holds the same setup text. Rejected as the only way: a host person would have to put a file in the right place.
- **A `wss://token@host` address.** One text, readable. Rejected: the token shows in it, chat programs turn it into a link and fetch it, and a relay address with an `@` is refused for good reason.
