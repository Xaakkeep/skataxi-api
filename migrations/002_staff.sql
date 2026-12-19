CREATE TABLE IF NOT EXISTS staff_users (
    id SERIAL PRIMARY KEY,
    role VARCHAR(16) NOT NULL,         -- 'driver' | 'reception'
    name VARCHAR(64) NOT NULL,         -- 'Михаил', 'Павел', 'Мария'
    car_model VARCHAR(64) NOT NULL DEFAULT '', -- 'Solaris', 'Белая Škoda'
    plate_number VARCHAR(32) NOT NULL DEFAULT '', -- 'Е773СА198', 'Н220СУ198'
    pin_code VARCHAR(32) NOT NULL UNIQUE,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Начальное заполнение твоих текущих водителей и ресепшена (PIN потом сменишь в админке)
INSERT INTO staff_users (role, name, car_model, plate_number, pin_code)
VALUES
    ('driver', 'Михаил', 'Solaris', 'Е773СА198', '1111'),
    ('driver', 'Павел', 'Белая Škoda', 'Н220СУ198', '2222'),
    ('reception', 'Ресепшен', '', '', '3333')
ON CONFLICT (pin_code) DO NOTHING;
