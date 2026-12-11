-- An Install card's commands are written when the card is shown (from the package and the
-- registry it installs from, which the configuration may change): no longer kept.
ALTER TABLE install_lines DROP COLUMN command;
ALTER TABLE install_added DROP COLUMN command;
