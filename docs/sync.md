# Sync protocol

Two of a person's own machines are paired once with a short code. After that they
can send clips to each other over the local network. The code is in `crates/sync`.
It works over any stream and opens no sockets itself.

Every message is a frame: a length in two bytes, big end first, then that many
bytes. A frame that is longer than the reader expects at that point is refused
before it is read. The first frame in each direction starts with the protocol
version, now 1. A side that sees another version stops.

When anything goes wrong, a side closes the connection. It never says why, so the
other side learns only that it ended.

## Pairing

One machine offers and shows a code of eight digits. The other accepts, and the
user types the code there.

| | From | Contents |
|---|---|---|
| 1 | offer | version, SPAKE2 message |
| 2 | accept | version, SPAKE2 message |
| 3 | offer | proof that it knows the code |
| 4 | accept | proof that it knows the code |
| 5 | offer | Noise `psk, e` |
| 6 | accept | Noise `e, ee, s, es`, holding its public key and name |
| 7 | offer | Noise `s, se`, holding its public key and name |
| 8 | accept | an empty Noise message, to say it has everything |

SPAKE2 turns the code into a strong shared secret. The identities given to it are
`hoardling pairing 1 offer` and `hoardling pairing 1 accept`, so version and role
are part of that secret. HKDF-SHA256 derives three keys from it: one for each
proof and one for Noise.

The transcript is `hoardling pairing`, the version, and messages 1 and 2. Each
proof is an HMAC-SHA256 of the transcript under that side's own key, so a proof
cannot be sent back to the machine it came from. Long-term keys and names are sent
only after both proofs hold.

Messages 5 to 8 are `Noise_XXpsk0_25519_ChaChaPoly_SHA256` with the transcript as
prologue. Both names and both public keys go into its running hash. If either side
saw a different version, role, name or key, the next message does not decrypt. Noise
also makes each side prove that it holds the private key it sends.

### One attempt for each code

A recording of a pairing holds nothing to test guesses against. Someone who takes
part in one can test a single code, and then the attempt is over.

A code is used up as soon as `offer_pairing` or `accept_pairing` is called with it,
whatever happens next. Calling again with the same code fails before anything is
sent. The app has to do its part: show a new code only when the user asks for one,
and never in answer to a failed attempt.

Someone between the two machines can make one guess against each of them, so two in
all, each with a chance of one in 100 million.

## Time limits

Pairing has 30 seconds from the moment the function is called, checked before every
read and write. The library cannot interrupt a read that is already waiting. The
app has to set a read and a write timeout on the socket, and call these functions
away from the thread that draws the window.

## What this does not protect against

- Someone who can see the code while it is shown and reaches the machine first.
- Someone who breaks connections. Each broken pairing uses up a code.
- Someone who watches the traffic. They see that two machines pair, and when.
- A machine that has been taken over. Its key lets the thief act as that machine
  until the others unpair it.
- Recorded traffic and a future quantum computer. X25519 does not withstand one.

If the connection dies while message 8 is under way, the accepting machine has the
other one in its list but not the reverse. Pairing again repairs that.

The `spake2` and `snow` crates have had no independent audit that they publish, and
`spake2` does not promise to run in constant time. Private keys, connection keys and
the secrets derived from the code are wiped after use. Copies that those two crates
make on the way, such as the code and Noise's chaining key, are not.
