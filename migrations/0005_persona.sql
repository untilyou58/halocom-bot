-- What the assistant is there to do: 'sales', 'care', 'advisor' or 'lead' (see src/persona.rs).
ALTER TABLE notebooks ADD COLUMN persona text NOT NULL DEFAULT 'sales';
