-- Features workstream: search index, lookup indexes and the built-in cosmetics
-- catalogue. Additive only.

-- ─── search ────────────────────────────────────────────────────────────────
-- Full-text index over plaintext message content. E2EE messages store an
-- empty `content`, so ciphertext is never indexed. URL punctuation is turned
-- into spaces so words inside links are searchable. Queries must use the
-- exact same expression to hit this index (see api/search.rs).
CREATE INDEX messages_content_fts ON messages
    USING GIN (to_tsvector('simple', translate(content, '/:.?=&#', '       ')))
    WHERE NOT deleted;

-- ─── media ─────────────────────────────────────────────────────────────────
CREATE INDEX uploads_thumbnail_key ON uploads (thumbnail_key) WHERE thumbnail_key IS NOT NULL;
CREATE INDEX attachments_key ON attachments (key);

-- Who added a guild GIF (lets CREATE_EXPRESSIONS holders delete their own).
ALTER TABLE gifs ADD COLUMN creator_id UUID;

-- ─── moderation / bots / e2ee lookups ─────────────────────────────────────
CREATE INDEX reports_guild ON reports (guild_id, created_at DESC);
CREATE INDEX webhooks_channel ON webhooks (channel_id);
CREATE INDEX webhooks_guild ON webhooks (guild_id);
CREATE INDEX applications_owner ON applications (owner_id);
CREATE INDEX interactions_expires ON interactions (expires_at);
CREATE INDEX mls_key_packages_user ON mls_key_packages (user_id);
CREATE INDEX scheduled_events_live ON scheduled_events (status, start_at) WHERE status IN ('scheduled', 'active');

-- ─── built-in profile effects ─────────────────────────────────────────────
-- Original, image-free effects rendered by the client's bundled particle /
-- gradient renderers. Colours are 0xRRGGBB integers.
INSERT INTO profile_effects (id, name, description, renderer, pack) VALUES
('019ab697-e800-7000-8000-0000000000e0', 'Starfall', 'Slow golden stars drifting down the card.',
 '{"renderer":"particles","colors":[16766720,16777215,12312063],"rate":14,"motion":"fall","size":1.1}', 'Built-in'),
('019ab697-e801-7000-8000-0000000000e1', 'Aurora', 'Shifting northern-lights gradient.',
 '{"renderer":"gradient","colors":[1752220,3329330,9055202],"speed":0.5,"angle":120}', 'Built-in'),
('019ab697-e802-7000-8000-0000000000e2', 'Embers', 'Warm sparks rising from below.',
 '{"renderer":"particles","colors":[16737095,16747520,16766720],"rate":22,"motion":"rise","size":0.8}', 'Built-in'),
('019ab697-e803-7000-8000-0000000000e3', 'Sakura Drift', 'Soft pink petals carried on a breeze.',
 '{"renderer":"particles","colors":[16761035,16752762,16773365],"rate":9,"motion":"drift","size":1.4}', 'Built-in'),
('019ab697-e804-7000-8000-0000000000e4', 'Neon Pulse', 'A fast magenta-to-cyan sweep.',
 '{"renderer":"gradient","colors":[16711935,65535,8388863],"speed":1.6,"angle":45}', 'Built-in'),
('019ab697-e805-7000-8000-0000000000e5', 'Bubbles', 'Translucent bubbles floating upward.',
 '{"renderer":"particles","colors":[11393254,8900331,15794175],"rate":7,"motion":"rise","size":1.8}', 'Built-in'),
('019ab697-e806-7000-8000-0000000000e6', 'Fireflies', 'Gentle glowing motes orbiting the avatar.',
 '{"renderer":"particles","colors":[14745440,11403055,16776960],"rate":6,"motion":"orbit","size":0.9}', 'Built-in'),
('019ab697-e807-7000-8000-0000000000e7', 'Confetti', 'A celebratory burst of colour.',
 '{"renderer":"particles","colors":[16729156,4886745,16766720,6737151,13369599],"rate":40,"motion":"burst","size":1.0}', 'Built-in');
