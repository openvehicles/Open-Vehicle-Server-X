-- 0019 (SPEC §8.4, §30 D21, stage 8): the grant-mail cap survives a
-- restart, the MySQL twin of the SQLite file. One row per grantee and UTC
-- day (the day number) counts the grant mails already sent; rows of past
-- days are deleted on write.
CREATE TABLE grant_mail_days (
  grantee_id BIGINT NOT NULL,
  day BIGINT NOT NULL,
  sent INT NOT NULL DEFAULT 0,
  PRIMARY KEY (grantee_id, day),
  CONSTRAINT grant_mail_days_user_fk FOREIGN KEY (grantee_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
