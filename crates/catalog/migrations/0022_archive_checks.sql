-- #124: what the archive checks found, on this PC only: neither events nor
-- checkpoints carry it, so a rebuilt catalog starts unchecked.
CREATE TABLE check_runs (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 kind TEXT NOT NULL CHECK(kind IN ('catalog','presence','content')),
 -- A document checked before this is still to be checked in this run.
 since TEXT NOT NULL,
 finished_at TEXT,
 -- Newest document the run covers: later ones are not left out by it.
 through INTEGER NOT NULL DEFAULT 0,
 files INTEGER NOT NULL DEFAULT 0 CHECK(files>=0),
 -- Files a presence run could not ask about.
 unchecked INTEGER NOT NULL DEFAULT 0 CHECK(unchecked>=0),
 detail TEXT NOT NULL DEFAULT '{}',
 PRIMARY KEY(vault_id,kind),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
-- The bytes of one document, downloaded and compared with their SHA-256.
CREATE TABLE content_checks (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 damaged INTEGER NOT NULL CHECK(damaged IN (0,1)),
 checked_at TEXT NOT NULL,
 PRIMARY KEY(vault_id,chat_id,message_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
