INSERT INTO staff_users (role, name, car_model, plate_number, pin_code)
VALUES ('auditor', 'Аудитор', '', '', '4444')
ON CONFLICT (pin_code) DO NOTHING;
