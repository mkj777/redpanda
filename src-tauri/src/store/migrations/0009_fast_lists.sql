-- Lists read only the rows they show, in order of date, see `store/list.rs`. For that every view
-- needs an index that starts with the folder and goes on with the date, also the ones that only
-- show unread or starred mail.
DROP INDEX messages_unseen;
CREATE INDEX messages_unread ON messages (folder_id, date) WHERE seen = 0;
DROP INDEX messages_flagged;
CREATE INDEX messages_starred ON messages (folder_id, date) WHERE flagged = 1;

-- What a server without CONDSTORE is compared with.
CREATE INDEX messages_answered ON messages (folder_id, uid) WHERE answered = 1;

-- The unread counts, without reading the messages themselves.
CREATE INDEX messages_unread_rows ON messages (folder_id, thread_key, message_id) WHERE seen = 0;

-- Copies of one message in several folders (Gmail labels).
CREATE INDEX messages_message_id ON messages (message_id) WHERE message_id IS NOT NULL;

-- Everything from one sender. Also what deleting an account goes by, in place of the index over
-- account and date, which nothing else used.
CREATE INDEX messages_sender ON messages (account_id, from_addr COLLATE NOCASE);
DROP INDEX messages_account_date;

-- The newsletter senders with their counts, again without reading the messages themselves.
DROP INDEX messages_unsubscribe;
CREATE INDEX messages_newsletters ON messages (account_id, from_addr, folder_id, date, message_id)
    WHERE unsubscribe IS NOT NULL;
