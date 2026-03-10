use rppal::gpio::Gpio;
use rppal::i2c::I2c;
use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

// Для точных микросекундных задержек используем крейт spin_sleep
// Добавьте его в Cargo.toml: spin_sleep = "1.2.0"
use spin_sleep;

// Константы для ADS7830 (из оригинальной статьи)
const ADS7830_ADDRESS: u16 = 0x4b;
const ADS7830_CHANNELS: [u8; 8] = [0x84, 0xc4, 0x94, 0xd4, 0xa4, 0xe4, 0xb4, 0xf4];

/// Структура для работы с АЦП ADS7830 через I2C
struct Ads7830 {
    i2c: I2c,
}

impl Ads7830 {
    fn new() -> Result<Self, Box<dyn Error>> {
        let mut i2c = I2c::new()?;
        i2c.set_slave_address(ADS7830_ADDRESS)?;
        Ok(Self { i2c })
    }

    /// Читает значение с указанного канала (0-7)
    fn read_channel(&mut self, channel: usize) -> Result<u8, Box<dyn Error>> {
        if channel >= ADS7830_CHANNELS.len() {
            return Err(format!("Канал {} вне диапазона 0-7", channel).into());
        }
        let cmd = [ADS7830_CHANNELS[channel]];
        let mut buffer = [0u8; 1];
        self.i2c.write_read(&cmd, &mut buffer)?;
        Ok(buffer[0])
    }
}

/// Программный ШИМ на GPIO (отдельный поток)
struct LedGpioPwm {
    stop_signal: Arc<AtomicBool>,
    duty_cycle: Arc<AtomicU16>, // значение от 0 до 1000 (соответствует range из оригинала)
    handle: Option<thread::JoinHandle<()>>,
}

impl LedGpioPwm {
    /// Создаёт новый программный ШИМ на указанном пине BCM.
    /// Частота ШИМ ~200 Гц (период 5 мс).
    fn new(pin: u8) -> Result<Self, Box<dyn Error>> {
        let stop_signal = Arc::new(AtomicBool::new(false));
        let duty_cycle = Arc::new(AtomicU16::new(0));

        let stop_signal_clone = stop_signal.clone();
        let duty_cycle_clone = duty_cycle.clone();

        let gpio = Gpio::new()?;
        let mut pin = gpio.get(pin)?.into_output();

        let handle = thread::spawn(move || {
            const PERIOD_US: u64 = 5000; // 200 Гц

            while !stop_signal_clone.load(Ordering::Relaxed) {
                let duty = duty_cycle_clone.load(Ordering::Relaxed) as u64;
                let high_us = duty * PERIOD_US / 1000;
                let low_us = PERIOD_US - high_us;

                if high_us > 0 {
                    pin.set_high();
                    if high_us > 2000 {
                        thread::sleep(Duration::from_micros(high_us - 1000));
                        spin_sleep::sleep(Duration::from_micros(1000));
                    } else {
                        spin_sleep::sleep(Duration::from_micros(high_us));
                    }
                }

                if low_us > 0 {
                    pin.set_low();
                    if low_us > 2000 {
                        thread::sleep(Duration::from_micros(low_us - 1000));
                        spin_sleep::sleep(Duration::from_micros(1000));
                    } else {
                        spin_sleep::sleep(Duration::from_micros(low_us));
                    }
                }
            }
            pin.set_low();
        });

        Ok(Self {
            stop_signal,
            duty_cycle,
            handle: Some(handle),
        })
    }

    fn write_value(&self, value: u16) {
        self.duty_cycle.store(value.min(1000), Ordering::Relaxed);
    }
}

impl Drop for LedGpioPwm {
    fn drop(&mut self) {
        self.stop_signal.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Основная логика приложения
struct AppLogic {
    ads: Ads7830,
    led: LedGpioPwm,
    running: Arc<AtomicBool>,
}

impl AppLogic {
    fn new() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            ads: Ads7830::new()?,
            led: LedGpioPwm::new(18)?, // GPIO 18 для светодиода
            running: Arc::new(AtomicBool::new(true)),
        })
    }

    /// Преобразует сырое значение с АЦП (0-255) в значение ШИМ (0-1000)
    /// на основе отклонения от центра (128).
    fn map_joystick_to_pwm(&self, raw: u8) -> u16 {
        // Вычисляем отклонение от центра (128)
        let center = 128_i16;
        let deviation = (raw as i16 - center).abs() as u16; // 0..128
        // Масштабируем 0..128 -> 0..1000
        (deviation as u32 * 1000 / 128) as u16
    }

    fn run(&mut self) -> Result<(), Box<dyn Error>> {
        println!("Запуск основного цикла. Управляйте джойстиком (ось X). Нажмите Ctrl+C для выхода.");

        while self.running.load(Ordering::SeqCst) {
            // Читаем значение с канала 0 (ось X джойстика)
            match self.ads.read_channel(0) {
                Ok(raw_value) => {
                    let pwm_value = self.map_joystick_to_pwm(raw_value);
                    self.led.write_value(pwm_value);
                    println!("ADC: {} -> PWM: {}", raw_value, pwm_value);
                }
                Err(e) => {
                    eprintln!("Ошибка чтения АЦП: {}", e);
                }
            }

            thread::sleep(Duration::from_millis(20)); // 50 Гц
        }

        Ok(())
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut app = AppLogic::new()?;

    let running = app.running.clone();
    ctrlc::set_handler(move || {
        println!("\nПолучен сигнал SIGINT, завершаем работу...");
        running.store(false, Ordering::SeqCst);
    })?;

    app.run()?;

    println!("Программа завершена.");
    Ok(())
}