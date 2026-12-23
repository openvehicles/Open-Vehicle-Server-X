# MP groups

A vehicle module can send a message to a group. Apps that follow the group see it. The OVMS apps use this for fleets and clubs.

## Groups are public

A group name is shared by every account on the server. It is not private to an owner.

- Anyone who knows the group name can follow the group and read its messages.
- Do not send anything private in a group message.
- Do not pick a name that is easy to guess, if the messages should stay within your group.

This is how the old OVMS server worked, and the new server keeps it.

## What the server accepts

- A group name is 1 to 32 characters: letters, digits, `_` and `-`. The server makes it upper case.
- An app can follow at most 16 groups.
- A message is not empty and is at most 1 KiB.
- A message must not hold control characters (anything below space, and the delete character). The server refuses such a message and does not pass it on.
- The server keeps the newest message per vehicle and group, and drops a vehicle's messages when its module disconnects.
