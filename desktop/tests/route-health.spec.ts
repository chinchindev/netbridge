import {test,expect} from '@playwright/test';

test('compares saved and draft routes, invalidates stale results and tests live path',async({page},info)=>{
 await page.goto('/');
 await page.getByRole('button',{name:'Quy tắc',exact:true}).click();
 const host='lab.example.org',input=page.getByRole('textbox',{name:'Hostname cần thử'});
 await input.fill(host);
 await page.getByRole('button',{name:'Kiểm tra quy tắc'}).click();
 await expect(page.locator('.probe-result')).toContainText('Internet USB');
 await page.locator('#rule-pattern').fill(host);
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await page.getByRole('button',{name:host,exact:true}).waitFor();
 await page.screenshot({path:info.outputPath('rules.png')});
 await expect(page.locator('.probe-result')).toHaveCount(0);
 await expect(page.locator('.rule-row').last()).toContainText('bị che');
 await page.getByRole('button',{name:'Đưa '+host+' lên',exact:true}).click();
 await expect(page.locator('.rule-pattern').nth(3)).toHaveText(host);
 await page.getByRole('button',{name:'Đưa '+host+' lên',exact:true}).click();
 await expect(page.locator('.rule-pattern').nth(2)).toHaveText(host);
 await page.getByRole('button',{name:'Kiểm tra quy tắc'}).click();
 await expect(page.locator('.probe-result')).toContainText('Đã lưu');
 await expect(page.locator('.probe-result')).toContainText('Internet USB');
 await expect(page.locator('.probe-result')).toContainText('LAN nội bộ');
 await page.getByRole('button',{name:'Thử kết nối thực tế'}).click();
 await expect(page.locator('.website-check')).toContainText('TLS');
 await input.fill('different.example.org');
 await expect(page.locator('.website-check')).toHaveCount(0);
 await expect(page.locator('.probe-result')).toHaveCount(0);
});

test('reviews Teams events around a selected incident time',async({page},info)=>{
 await page.goto('/');
 await page.getByRole('button',{name:'Giám sát mạng',exact:true}).click();
 await page.getByRole('heading',{name:'Dòng thời gian sự cố'}).scrollIntoViewIfNeeded();
 await page.screenshot({path:info.outputPath('monitor.png')});
 await page.getByRole('button',{name:'Xem sự cố',exact:true}).click({timeout:3000});
 await expect(page.locator('.incident-results')).toContainText('ms-teams.exe');
});
