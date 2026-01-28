set(MCU_FLAGS
    -mcpu=cortex-m4
    -mthumb
    -mfpu=fpv4-sp-d16
    -mfloat-abi=hard
)

set(MCU_DEFS
    USE_HAL_DRIVER
    STM32G474xx
)