-- STORAGE-03: after a fork the branch whose first event reached the channel
-- first wins. The events of the other branch are set aside: they never
-- change the catalog, and an event chained to one of them is set aside too.
CREATE TABLE fork_set_aside (
 vault_id BLOB NOT NULL REFERENCES vaults(vault_id),
 event_hash BLOB NOT NULL CHECK(length(event_hash)=32),
 seq INTEGER NOT NULL CHECK(seq>0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 PRIMARY KEY(vault_id,event_hash)
) STRICT;
-- Each fork seen: where it happened, the message of the event kept, and
-- whether this PC lost it (its own branch was not kept: it must realign).
CREATE TABLE forks (
 vault_id BLOB NOT NULL REFERENCES vaults(vault_id),
 seq INTEGER NOT NULL CHECK(seq>0),
 kept_message_id INTEGER NOT NULL CHECK(kept_message_id>0),
 lost INTEGER NOT NULL CHECK(lost IN (0,1)),
 PRIMARY KEY(vault_id,seq)
) STRICT;
-- Archives blocked by a fork under the old rule are examined again: the
-- events refused are read once more by the next channel check.
UPDATE observations SET validation_state='unvalidated'
 WHERE marker_type='event' AND validation_state='conflict'
 AND vault_id IN (SELECT vault_id FROM vaults WHERE read_only_reason='event_fork');
UPDATE vaults SET read_only_reason=NULL WHERE read_only_reason='event_fork';
