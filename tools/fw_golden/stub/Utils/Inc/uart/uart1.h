#pragma once
#include <stdbool.h>
#include <stdint.h>
typedef enum { HAL_OK = 0 } HAL_StatusTypeDef;
bool mcu_utils_uart1_tx_ready(void);
HAL_StatusTypeDef mcu_utils_uart1_write(uint8_t* tx_data, uint16_t tx_len, bool wait);
