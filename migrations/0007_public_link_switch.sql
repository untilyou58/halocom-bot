-- Turning the public chat link off keeps its address, so turning it back on
-- does not break links the shop has already shared.
ALTER TABLE notebooks ADD COLUMN public_enabled boolean NOT NULL DEFAULT false;
UPDATE notebooks SET public_enabled = true WHERE public_token IS NOT NULL;
