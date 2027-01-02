-- Who took the session's playback over, if it was asked to stop for that: the device's `DeviceName`,
-- `Client` and `DeviceId` as JSON. Null once `stop_requested_at` is.
ALTER TABLE sessions ADD COLUMN stop_taken_over_by TEXT;
