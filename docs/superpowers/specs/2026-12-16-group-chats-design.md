# Group chats

Status: approved on 2026-12-16. Tracks DNSMeshProtocol#77.

## Why

DNSMesh only does one-to-one chats. A family or a small team has to send the
same text to each person, and the answers land in separate chats. We want one
chat that a small group shares, without changing the servers.

## What people see

- **New group:** pick a name and up to 19 contacts, so 20 people with you.
- **Invite:** if you know the person who made the group, it shows up in your
  chats. If you do not, it waits in Requests with the group name, who made it
  and who is in it. You choose Join or Ignore. This also holds if you have no
  contacts yet, when private messages from strangers go straight in today.
- **Chat:** one thread. Every message shows who wrote it. Everyone can write to
  everyone. What you wrote stays as long as what you received.
- **Members:** everyone can see the list. Everyone can leave, except the person
  who made the group: they can close it instead. Only they can add, remove or
  rename. Someone you blocked is marked "blocked by you" and their messages stay
  hidden.
- **If some copies fail:** the message says who did not get it, with a Try again
  button that only sends the missing copies.

```
 Chats               |  Dinner club                 4 people  ...
---------------------+--------------------------------------------
 # Dinner club     2 |  bob     Friday at 8?
   ana@dnsmesh.io    |  ana     Works for me
   bob@dnsmesh.de    |                        I'll bring dessert
                     |                        Not sent to kim. Try again
```

## Goals

- Works on today's servers with no server change.
- Servers cannot read messages, group names or member lists, and no record says
  "this is a group message".
- Someone who misses a member change catches up without doing anything.
- Nobody is dropped from a message silently.

## Not in this version

Pictures, old messages for new members, more than one person in charge, groups
over 20, and the same identity on two devices.

## What to be honest about in the app

- Removing someone stops new messages to them. They keep what they already have.
- A message waits one day. Someone away for longer misses it.
- A server can still guess. Twenty messages to the same twenty people at the
  same moment looks like a group, even though nothing says so.
- If the person who made the group loses their identity, the group keeps
  working but nobody can change the list. Make a new group.

## Approaches

**A. One encrypted copy per person, group details inside the encryption
(chosen).** Each copy is a normal message. The group id sits inside the
encrypted part. Costs one send per person, which is why groups stop at 20.

**B. The same, with the group id outside the encryption.** This is what #77
proposes, as a field in the AAD. The AAD is built from the message header, and
the header is published in the clear, so anyone reading DNS could tell which
messages belong to one group and work out who is in it. It gains nothing
over A.

**C. One shared group key.** One copy for everyone, so it fits hundreds of
people. It needs a new key every time someone leaves and a way to hand keys to
people who are offline. Too much for small groups. A leaves room for it later.

## How it works

### Inside the message

The encrypted part already starts with a small header that holds the sender's
address. Group messages add:

| field | meaning |
|---|---|
| `g` | group id, 16 bytes, a hash of the owner's signing key and a random number |
| `gk` | kind: `msg`, `list`, `ack`, `ask`, `leave` |
| `gv` | version of the member list the sender has |
| `gm` | id of this group message, the same in every copy |

Plain one-to-one messages do not change. If the header would go over its
256-byte limit, the send is refused with a clear error. Today the library also
leaves the header out when it cannot see that the other side supports it. Group
copies always carry it. A copy without the group id would show up as a private
message.

### The member list

A `list` message holds the group name, the version, and for each member the
address and both public keys. It goes to one person at a time like any message.

- The random number behind the group id is in every list. Only the person whose
  key and number give that id can send lists for the group, and only a higher
  version counts. No member can pretend to run it.
- Each member has the version they were added in. Someone who left ignores lists
  that still have them from before, and sees a later one as a new invite.
- Keys come from the list. If you already have that address as a contact with
  other keys, the app keeps yours, warns you, and does not send to that person
  in this group until you sort it out.
- Members are stored with the group, not in your contacts. Being in a group
  with someone does not let them message you privately without a request, also
  when you have no contacts at all.
- A list from the person who runs a group you joined is always read, even if you
  blocked them. Otherwise your list would go stale without you knowing.

### Joining and leaving

- Group messages that arrive before you choose are held for up to a day, and
  show once you join, if their sender is still in the group. After Ignore, or after you leave, they are dropped. If you
  are added again later, that is a new invite.
- Joining answers `ack`. Until then the member list shows "not joined yet". After
  a day it says "No answer. Ask them to add you as a contact", because an invite
  from a server their app never looks at does not arrive.
- Someone who is removed gets a last list with no members. Their app closes the
  group. Nobody sends them the new list, also not when their app asks.

### Catching up

- You get a list: your app answers `ack` with the version. The owner's app sends
  the list again once a day, for up to 7 days, to anyone who has not answered.
- You see a higher version than yours: your app sends `ask` to the owner, at most
  once an hour, and gets the list back.
- The owner sees a lower version from a current member: their app sends that
  person the list.
- You get a message from someone who is not in your list and who has a newer
  list than you: it is held, the app asks for the list, and the message shows
  once the list has that person. Held messages are dropped after a day. If their
  list is not newer than yours, they were removed and the message is dropped.
- You leave: your app tells everyone. Their apps stop sending to you, and the
  owner's app makes it official with a new list.
- The owner closes the group: a last list with no members. The chat stays,
  read-only.

### Sending

- One send per member, each with the one-day lifetime. All group writes together
  stay under 40 a second, because a node accepts 50 a second from one address
  and drops the rest. Each write is tried again before a copy counts as failed.
- The member list is sent in a short binary form. Full text for 20 people would
  take several times more writes.
- Copies skip the extra "you have mail" record for strangers, except on the first
  list.
- The app keeps the result for each person. Try again sends only the failed
  copies, with the same `gm`. A copy that did arrive the first time is ignored.
- Settings gets a second choice, "Keep group messages available for", with one
  day as the default. One-to-one stays at one hour.

### Receiving

The check for new mail also looks at the servers of group members. A message
with a group id from a member goes to the group chat. Without a group id, the
same person is treated as today: contact or request. `list`, `ack`, `ask` and
`leave` are handled by the library and never shown as text.

### Where the work goes

- **dnsmesh-rs:** the header fields, tables for groups and members, the rules
  above, and calls to create, change, join, leave, list and send. The send call
  returns a result per member. Received messages say which group they belong to.
- **dnsmesh-app:** the screens, the group id on saved messages, and the retry.
- **DNSMeshProtocol:** a written description of the header fields.
- **Order:** library first, in two changes (member lists, then messages), then
  the app.

## Limits we know

- A node keeps at most 64 records per name, and one person has 10 names per
  node. So at most about 640 messages a day from one node to one person, less
  if they land unevenly. Past that a copy fails and shows as not sent.
- A message to 20 people is about 200 writes, so about five seconds of sending.
- A day of messages makes each check for mail bigger. The plan must measure a
  busy 20-person day on a real node before the app part starts.

## How we know it works

- Library tests for every rule above, including: a list from the wrong person, an
  old version, a message from someone not in the list yet, a retry after a copy
  had arrived, a removed member, messages before joining and after leaving, and a
  header that is too long.
- A send to 19 people against a node with the default limits, with none dropped.
- A test that reads everything published and finds no group id, name or address
  of another member.
- A real group across two nodes with three identities.

## Needs first

- Contacts by full address (dnsmesh-rs#29).
- Messages that wait up to a day (dnsmesh-rs#30). It also keeps a used one-time
  key for ten more minutes. DNS can hand out a used key for about a minute after
  it is deleted, and in a busy group that would lose messages.

## Choices I made that nobody asked about

- Held messages wait one day, the list is repeated for 7 days, `ask` at most once
  an hour.
- The owner closes a group instead of leaving it.
- Sent group messages are kept as long as received ones. One-to-one sent messages
  still go after 24 hours.
- Requests come first for strangers once you are in a group, even with no
  contacts.

## Left to the builder

Table layout, function names, exact wording, and where the list of members sits
on screen.
