CREATE TABLE IF NOT EXISTS slots (
    id SERIAL PRIMARY KEY,
    ride_date DATE NOT NULL,
    shift_group VARCHAR(32) NOT NULL, -- 'morning_1', 'morning_2', 'evening_1830', 'evening_2210', 'evening_2300'
    period VARCHAR(16) NOT NULL,      -- 'morning' | 'evening'
    departure_time TIME NOT NULL,
    direction VARCHAR(128) NOT NULL,  -- 'от Чёрной речки', 'от Беговой', 'до Беговой', 'до Чёрной речки'
    sort_order INT NOT NULL DEFAULT 0,
    UNIQUE (ride_date, shift_group, direction)
);

CREATE TABLE IF NOT EXISTS bookings (
    id SERIAL PRIMARY KEY,
    slot_id INT NOT NULL REFERENCES slots(id) ON DELETE CASCADE,
    display_text VARCHAR(128) NOT NULL, -- Например: 'Гриб' или 'Антонова до Горской'
    device_token UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS assigned_vehicles (
    id SERIAL PRIMARY KEY,
    slot_id INT NOT NULL REFERENCES slots(id) ON DELETE CASCADE,
    driver_type VARCHAR(32) NOT NULL,   -- 'mikhail', 'pavel', 'yandex'
    title VARCHAR(128) NOT NULL,        -- 'Михаил · Solaris Е773СА198'
    details VARCHAR(256) NOT NULL DEFAULT '',
    status VARCHAR(32) NOT NULL DEFAULT 'assigned', -- 'assigned' | 'arrived'
    parking_note VARCHAR(128) NOT NULL DEFAULT '',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_slots_date ON slots(ride_date);
CREATE INDEX IF NOT EXISTS idx_bookings_slot ON bookings(slot_id);
CREATE INDEX IF NOT EXISTS idx_vehicles_slot ON assigned_vehicles(slot_id);
