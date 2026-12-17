-- Password and passkey sign-in: off, people sign in through the providers alone.
ALTER TABLE instance_settings ADD COLUMN local_sign_in boolean NOT NULL DEFAULT true;
