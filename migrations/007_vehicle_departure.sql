-- Фиксация точного времени отъезда машины (кнопка «Уехал»)
ALTER TABLE trip_logs ADD COLUMN IF NOT EXISTS departed_at TIMESTAMPTZ;
