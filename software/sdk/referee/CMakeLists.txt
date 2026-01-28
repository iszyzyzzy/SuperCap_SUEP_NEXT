add_library(referee_unit_sdk STATIC
    src/referee_unit_sdk.c
)

target_include_directories(referee_unit_sdk PUBLIC
    ./include
)

target_include_directories(referee_unit_sdk PRIVATE
    ./src
)

target_compile_options(referee_unit_sdk PRIVATE
    ${MCU_FLAGS}

    -fdata-sections
    -ffunction-sections
    -fstack-usage

    -Wall
    -Wextra
    -Wshadow
    -Wdouble-promotion
    -Wlogical-op
    -Wpointer-arith
)