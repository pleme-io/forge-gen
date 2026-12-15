CREATE TABLE payments (
    payment_id TEXT PRIMARY KEY,
    order_id TEXT NOT NULL REFERENCES orders (order_id),
    amount NUMERIC(12, 2) NOT NULL,
    settled_at TIMESTAMPTZ
);

CREATE INDEX payments_order_id ON payments (order_id);
