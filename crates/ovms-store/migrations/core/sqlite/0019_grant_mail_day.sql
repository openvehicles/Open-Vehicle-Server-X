-- 0019 (SPEC §8.4, §30 D21, stage 8): the grant-mail cap survives a
-- restart. One row per grantee and UTC day (the day number, UTC
-- milliseconds / 86 400 000) counts the grant mails already sent to that
-- grantee; only a mail that is sent counts. Rows of past days are deleted
-- on write, so the table stays at one row per grantee.
CREATE TABLE grant_mail_days (
  grantee_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  day INTEGER NOT NULL,
  sent INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (grantee_id, day)
);
