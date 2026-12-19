-- 1. Журнал поездок, вызовов Яндекс Такси и нарушений (поздние отмены < 1 часа, неявки)
CREATE TABLE IF NOT EXISTS trip_logs (
    id SERIAL PRIMARY KEY,
    event_type VARCHAR(32) NOT NULL, -- 'driver_trip', 'yago_taxi', 'yago_request', 'late_cancel', 'no_show'
    ride_date DATE NOT NULL,
    shift_group VARCHAR(32) NOT NULL,
    slot_time VARCHAR(16) NOT NULL,
    direction VARCHAR(64) NOT NULL,
    driver_name VARCHAR(128),
    vehicle_info VARCHAR(128),
    employee_name VARCHAR(128),
    passengers_count INT NOT NULL DEFAULT 0,
    passengers_list TEXT,
    minutes_before_departure INT,
    is_penalty BOOLEAN NOT NULL DEFAULT FALSE,
    recorded_by VARCHAR(128) NOT NULL,
    notes TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_trip_logs_ride_date ON trip_logs(ride_date);
CREATE INDEX IF NOT EXISTS idx_trip_logs_event_type ON trip_logs(event_type);
CREATE INDEX IF NOT EXISTS idx_trip_logs_driver_name ON trip_logs(driver_name);

-- 2. Таблица активных запросов 2-й машины Ya.Go от штатных водителей на конкретный рейс
CREATE TABLE IF NOT EXISTS yago_requests (
    id SERIAL PRIMARY KEY,
    ride_date DATE NOT NULL,
    shift_group VARCHAR(32) NOT NULL,
    requested_by VARCHAR(128) NOT NULL,
    cars_needed INT NOT NULL DEFAULT 1,
    note TEXT,
    resolved BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_yago_requests_date ON yago_requests(ride_date, resolved);
