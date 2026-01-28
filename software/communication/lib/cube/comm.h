#ifndef comm_H
#define comm_H

#ifdef __cplusplus
extern "C" {
#endif

#include "stm32g4xx_hal.h"

#define DEAD_TIME 60
#define MULT_LED_Pin GPIO_PIN_12
#define MULT_LED_GPIO_Port GPIOA

void Error_Handler(void);

#ifdef __cplusplus
}
#endif

#endif