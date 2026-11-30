-- Pending MLS welcomes are paged per device, acked and pruned (30-day TTL,
-- revoked recipients). Those scans only ever touch welcome rows, which are a
-- small fraction of the ordered relay log. Additive only.
CREATE INDEX mls_messages_welcomes ON mls_messages (created_at) WHERE kind = 'welcome';
