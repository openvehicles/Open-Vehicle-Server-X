-- The six Perl server v3 tables `import-perl` reads (SPEC section 18),
-- copied from the reference schema `v3/server/ovms_server.sql`. Test
-- fixture only: the reference tree is never read by the tests.

DROP TABLE IF EXISTS `ovms_apitokens`;
CREATE TABLE `ovms_apitokens` (
  `owner` int(10) unsigned NOT NULL,
  `token` varchar(64) NOT NULL,
  `application` varchar(32) NOT NULL DEFAULT '',
  `purpose` varchar(80) NOT NULL DEFAULT '',
  `permit` varchar(255) NOT NULL DEFAULT 'none',
  `created` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  `refreshed` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  `lastused` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  PRIMARY KEY (`owner`,`token`),
  KEY `token` (`token`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: API tokens';

DROP TABLE IF EXISTS `ovms_carmessages`;
CREATE TABLE `ovms_carmessages` (
  `owner` int(10) unsigned NOT NULL DEFAULT '0',
  `vehicleid` varchar(32) NOT NULL DEFAULT '' COMMENT 'Unique vehicle ID',
  `m_code` char(1) NOT NULL DEFAULT '',
  `m_valid` tinyint(1) NOT NULL DEFAULT '1',
  `m_msgtime` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  `m_paranoid` tinyint(1) NOT NULL DEFAULT '0',
  `m_ptoken` varchar(32) NOT NULL DEFAULT '',
  `m_msg` varchar(255) NOT NULL DEFAULT '',
  PRIMARY KEY (`owner`,`vehicleid`,`m_code`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: Stores vehicle messages';

DROP TABLE IF EXISTS `ovms_cars`;
CREATE TABLE `ovms_cars` (
  `vehicleid` varchar(32) NOT NULL DEFAULT '' COMMENT 'Unique vehicle ID',
  `vehiclename` varchar(64) NOT NULL DEFAULT '',
  `owner` int(10) unsigned NOT NULL DEFAULT '0' COMMENT 'Owner user ID.',
  `telephone` varchar(48) NOT NULL DEFAULT '',
  `carpass` varchar(255) NOT NULL DEFAULT '' COMMENT 'Car password',
  `userpass` varchar(255) NOT NULL DEFAULT '' COMMENT 'User password (optional)',
  `cryptscheme` varchar(1) NOT NULL DEFAULT '0',
  `v_ptoken` varchar(32) NOT NULL DEFAULT '',
  `v_server` varchar(32) NOT NULL DEFAULT '*',
  `v_type` varchar(10) NOT NULL DEFAULT 'CAR',
  `deleted` tinyint(1) NOT NULL DEFAULT '0',
  `changed` datetime NOT NULL DEFAULT '1900-01-01 00:00:00',
  `v_lastupdate` datetime NOT NULL DEFAULT '1900-01-01 00:00:00',
  `couponcode` varchar(32) NOT NULL DEFAULT '',
  PRIMARY KEY (`owner`,`vehicleid`),
  KEY `owner` (`owner`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: Stores vehicle current data';

DROP TABLE IF EXISTS `ovms_historicalmessages`;
CREATE TABLE `ovms_historicalmessages` (
  `owner` int(10) unsigned NOT NULL DEFAULT '0',
  `vehicleid` varchar(32) NOT NULL DEFAULT '' COMMENT 'Unique vehicle ID',
  `h_timestamp` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  `h_recordtype` varchar(32) NOT NULL DEFAULT '',
  `h_recordnumber` int(5) NOT NULL DEFAULT '0',
  `h_data` text NOT NULL,
  `h_expires` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  PRIMARY KEY (`owner`,`vehicleid`,`h_recordtype`,`h_recordnumber`,`h_timestamp`),
  KEY `h_expires` (`h_expires`),
  KEY `h_recordtype` (`h_recordtype`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: Stores historical data records';

DROP TABLE IF EXISTS `ovms_notifies`;
CREATE TABLE `ovms_notifies` (
  `owner` int(10) unsigned NOT NULL DEFAULT '0',
  `vehicleid` varchar(32) NOT NULL DEFAULT '' COMMENT 'Unique vehicle ID',
  `appid` varchar(128) NOT NULL DEFAULT '' COMMENT 'Unique App ID',
  `pushtype` varchar(16) NOT NULL DEFAULT '',
  `pushkeytype` varchar(16) NOT NULL DEFAULT '',
  `pushkeyvalue` varchar(256) NOT NULL DEFAULT '',
  `lastupdated` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  `active` tinyint(1) NOT NULL DEFAULT '1',
  PRIMARY KEY (`owner`,`vehicleid`,`appid`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: Stores app notification configs';

DROP TABLE IF EXISTS `ovms_owners`;
CREATE TABLE `ovms_owners` (
  `owner` int(10) unsigned NOT NULL,
  `name` varchar(60) NOT NULL DEFAULT '',
  `mail` varchar(254) NOT NULL DEFAULT '',
  `pass` varchar(128) NOT NULL DEFAULT '',
  `status` tinyint(4) NOT NULL DEFAULT '0',
  `deleted` tinyint(1) NOT NULL DEFAULT '0',
  `changed` datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  PRIMARY KEY (`owner`),
  KEY `name` (`name`)
) ENGINE=MyISAM DEFAULT CHARSET=utf8 COMMENT='OVMS: Stores vehicle owners';
