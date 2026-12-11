-- What a Maintainer chose for a command of the Install card, by package: hidden from visitors,
-- or shown. Shown is their word for a command its registry does not verify (it shows,
-- "not verified"); without a choice, a command shows when verified or added by hand.
ALTER TABLE install_hidden RENAME TO install_visibility;
ALTER TABLE install_visibility RENAME COLUMN hidden_by TO set_by;
ALTER TABLE install_visibility RENAME COLUMN hidden_at TO set_at;
-- the rows so far hid their command
ALTER TABLE install_visibility ADD COLUMN shown boolean NOT NULL DEFAULT false;
ALTER TABLE install_visibility ALTER COLUMN shown DROP DEFAULT;
