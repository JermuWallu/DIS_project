# The Town Is the Database

## Problem statement
How might we make a ten-minute video where walking around a small game world *proves* that the distributed database works?

## Recommended direction
A 2D tile town in the style of the old Pokémon games, run by the server in ticks. You walk, train, chat, inspect and trade. A script on a VM fills the town with about 30 players who connect just like real clients. Write "give me money" in the chat, and they all trade with you at once.

An admin can press a key to show the layer underneath: three crystals for primary, standby and replica, a spark for every save, and text such as `+150 XP · primary + standby · 14 ms`. Then the primary is killed with everyone in town. The sparks hang, the standby takes over, and the total gold is unchanged.

Players see a game and admins see the database, so the scene shows access control too. The server sends the layer only to admins (Part 1 Table 1: "view database status"), so it isn't just hidden in the client.

## Key assumptions to validate
- [ ] 30 players training and paying at once stay smooth on the R710. *Load test before drawing any crystals.*
- [ ] Walking feels fine at 5 ticks per second. *Try it as soon as walking works.*
- [ ] A viewer understands the crystals from labels and one sentence. *Show someone a 20-second clip.*

## MVP scope, in build order
1. Walk, train, chat, trade and inspect in the town
2. The crowd script and "give me money"
3. Admin layer: crystals, then sparks, then numbers, with a key to show or hide it

Every step leaves something worth showing. If step 2 isn't running on the VMs by Sunday 27 Dec, 14:00, the current version is submitted.

## Not doing (and why)
- **Region databases and moving characters between realms:** conflicts with Part 1 §3.3, where a character belongs to one realm
- **World entities on the map:** not needed for the key scene
- **Clever bots:** they wander, train and answer one phrase
- **Fighting, items, sound, more maps:** nothing about databases to show

## Open questions
None.
